use super::*;

// ============================================================
// 管理者デバッグ用 API (複数勢力一括生成・アカウント切替・AP付与)
// ============================================================

#[derive(Serialize)]
pub struct AdminDebugAccount {
    pub id: i64,
    pub username: String,
    pub ap: i64,
    pub max_ap: i64,
    pub faction_id: i64,
    pub faction_name: String,
    pub faction_color_id: i64,
    pub is_leader: bool,
    pub is_vice_leader: bool,
    pub is_online: bool,
    pub last_disconnected_at: Option<i64>,
    pub registered_ip: Option<String>,
    pub last_ip: Option<String>,
    pub last_user_agent: Option<String>,
    pub registered_remote_host: Option<String>,
    pub last_remote_host: Option<String>,
    pub created_at: String,
}

#[derive(Deserialize)]
pub struct AdminReverseDnsQuery {
    pub ip: String,
}

pub async fn admin_reverse_dns(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<AdminReverseDnsQuery>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _admin_id = match resolve_admin(&state, &headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let parsed_ip = match query.ip.trim().parse::<std::net::IpAddr>() {
        Ok(addr) => addr.to_canonical(),
        Err(_) => return api_err(StatusCode::BAD_REQUEST, "無効な IP アドレスです"),
    };
    let canonical_str = parsed_ip.to_string();
    match state.lookup_reverse_dns(parsed_ip).await {
        Ok((hostname, cached)) => Json(serde_json::json!({
            "ip": canonical_str,
            "hostname": hostname,
            "cached": cached,
        }))
        .into_response(),
        Err(msg) => api_err(StatusCode::SERVICE_UNAVAILABLE, msg),
    }
}

pub async fn admin_debug_list_accounts(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _admin_id = match resolve_admin(&state, &headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };

    match build_admin_debug_accounts_snapshot(&state).await {
        Ok((season_id, entity_generation, accounts, factions)) => Json(serde_json::json!({
            "season_id": season_id,
            "entity_generation": entity_generation,
            "accounts": accounts,
            "factions": factions,
        }))
        .into_response(),
        Err(response) => response,
    }
}

#[cfg(test)]
pub(super) async fn build_admin_debug_accounts(
    state: &AppState,
) -> Result<Vec<AdminDebugAccount>, Response> {
    let (_, _, accounts, _) = build_admin_debug_accounts_snapshot(state).await?;
    Ok(accounts)
}

pub(super) async fn build_admin_debug_accounts_snapshot(
    state: &AppState,
) -> Result<(i64, String, Vec<AdminDebugAccount>, Vec<FactionSummary>), Response> {
    // 定期保存 (flush_pending_client_meta) と同じロック順 (client_meta_flush_lock -> season_lifecycle_lock) で
    // 共有ロックを取り、DB 読み取りと保留接続情報の参照を同一フラッシュ時点に揃える。
    let _meta_flush_guard = state.client_meta_flush_lock.read().await;
    // マップ再生成・シーズン切替をまたいで旧ユーザーの保留切断時刻を再採番後の別ユーザーへ結び付けないよう、
    // 世代確認・保留時刻退避・DB読み取りを season_lifecycle_lock.read 配下で同一世代に揃える。
    let _lifecycle_guard = state.season_lifecycle_lock.read().await;
    let online_id_set: std::collections::HashSet<i64> =
        state.ws_user_counts.iter().map(|e| *e.key()).collect();
    let season_id = state.current_season_id();
    let cur_mgen = state.map_generation.load(Ordering::Acquire);
    // 定期保存と交差して pending_last_disconnected が削除されても切断時刻が消えないよう、
    // 最初の DB 読み取りより前に保留中の ID と時刻をまとめて控える。
    let pending_disc_snapshot: std::collections::HashMap<i64, i64> = state
        .pending_last_disconnected
        .iter()
        .filter_map(|entry| {
            let (sid, generation, ts) = *entry.value();
            (sid == season_id && generation == cur_mgen).then_some((*entry.key(), ts))
        })
        .collect();
    let entity_generation = match state.current_entity_generation().await {
        Ok(gen) => gen,
        Err(e) => return Err(api_internal_err("エンティティ世代取得失敗", e)),
    };
    let mut read_tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return Err(api_internal_err("デバッグ一覧読み取りTX開始失敗", e)),
    };
    let rows = match sqlx::query(
        r#"
        SELECT
            u.id,
            u.username,
            u.ap,
            u.last_disconnected_at,
            u.registered_ip,
            u.last_ip,
            u.last_user_agent,
            u.created_at,
            COALESCE(f.id, 0) AS faction_id,
            COALESCE(f.name, '') AS faction_name,
            COALESCE(f.color_id, 0) AS faction_color_id,
            CASE WHEN f.id IS NOT NULL AND f.leader_user_id = u.id THEN 1 ELSE 0 END AS is_leader,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        ORDER BY (f.id IS NULL) ASC, f.id ASC, is_leader DESC, is_vice_leader DESC, u.id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *read_tx)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return Err(api_internal_err("デバッグアカウント一覧取得失敗", e)),
    };

    let max_ap = state.effective_max_ap();
    let cur_sid = state.current_season_id();
    let cur_mgen_after = state.map_generation.load(Ordering::Acquire);
    let accounts: Vec<AdminDebugAccount> = rows
        .into_iter()
        .map(|r| {
            let id: i64 = r.get("id");
            let is_online = online_id_set.contains(&id);
            let last_disconnected_at = if is_online {
                None
            } else {
                let db_last_disc: Option<i64> = r.get("last_disconnected_at");
                let snap_disc = pending_disc_snapshot.get(&id).copied();
                let live_disc = state
                    .pending_last_disconnected
                    .get(&id)
                    .filter(|v| v.0 == cur_sid && v.1 == cur_mgen_after)
                    .map(|v| v.2);
                let pending_disc = match (snap_disc, live_disc) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                match (db_last_disc, pending_disc) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            };
            let registered_ip =
                crate::auth::normalize_recorded_ip(r.get::<Option<String>, _>("registered_ip"));
            let db_last_ip =
                crate::auth::normalize_recorded_ip(r.get::<Option<String>, _>("last_ip"));
            let db_last_ua: Option<String> = r.get("last_user_agent");
            let pending_meta = state
                .pending_client_meta
                .get(&id)
                .filter(|v| v.season_id == cur_sid && v.map_generation == cur_mgen_after)
                .map(|v| (v.ip.clone(), v.user_agent.clone()));
            let (last_ip, last_user_agent) = match pending_meta {
                Some((p_ip, p_ua)) => (
                    p_ip.or(db_last_ip),
                    crate::auth::merge_user_agent_preserving_ch(db_last_ua, p_ua),
                ),
                None => (db_last_ip, db_last_ua),
            };
            let registered_remote_host = registered_ip
                .as_deref()
                .and_then(|ip_str| state.get_cached_reverse_dns(ip_str).flatten());
            let last_remote_host = last_ip
                .as_deref()
                .and_then(|ip_str| state.get_cached_reverse_dns(ip_str).flatten());
            AdminDebugAccount {
                id,
                username: r.get("username"),
                ap: r.get("ap"),
                max_ap,
                faction_id: r.get("faction_id"),
                faction_name: r.get("faction_name"),
                faction_color_id: r.get("faction_color_id"),
                is_leader: r.get::<i64, _>("is_leader") != 0,
                is_vice_leader: r.get::<i64, _>("is_vice_leader") != 0,
                is_online,
                last_disconnected_at,
                registered_ip,
                last_ip,
                last_user_agent,
                registered_remote_host,
                last_remote_host,
                created_at: r.get("created_at"),
            }
        })
        .collect();

    let faction_rows = match sqlx::query(
        r#"
        SELECT f.id, f.name, f.color_id, f.leader_user_id, COALESCE(u.username, '(不在)') AS leader_name,
               f.initial_core_used, f.territory_count, f.core_count, f.join_policy,
               f.protection_remaining_ticks,
               COALESCE(mc.member_count, 0) AS member_count
        FROM factions f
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
    .fetch_all(&mut *read_tx)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return Err(api_internal_err("管理者勢力一覧取得失敗", e)),
    };

    let factions: Vec<FactionSummary> = faction_rows
        .into_iter()
        .map(|r| FactionSummary {
            id: r.get("id"),
            name: r.get("name"),
            color_id: r.get("color_id"),
            leader_user_id: r.get("leader_user_id"),
            leader_name: r.get("leader_name"),
            initial_core_used: r.get("initial_core_used"),
            territory_count: r.get("territory_count"),
            core_count: r.get("core_count"),
            join_policy: r.get("join_policy"),
            member_count: r.get("member_count"),
            protection_remaining_ticks: r.get("protection_remaining_ticks"),
        })
        .collect();

    Ok((season_id, entity_generation, accounts, factions))
}

#[derive(Deserialize)]
pub struct AdminSeedFactionsPayload {
    pub faction_count: Option<usize>,
    pub members_per_faction: Option<usize>,
    pub initial_ap: Option<i64>,
    pub place_initial_core: Option<bool>,
}

pub async fn admin_debug_seed_factions(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminSeedFactionsPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    if !state.config.dev_mode {
        return api_err(StatusCode::FORBIDDEN, "開発モードが無効です");
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();

    // 高負荷な Argon2id ハッシュ化は action_mutex 取得前に完了させる
    let Some(permit) = state.acquire_argon2_permit().await else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "認証処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let generated_password = generate_random_password(12);
    let pw_for_hash = generated_password.clone();
    let pw_hash = match crate::api::spawn_argon2(permit, move || hash_password(&pw_for_hash)).await {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => return api_internal_err("デバッグパスワードハッシュ失敗", e),
        Err(e) => return api_internal_err("デバッグパスワードハッシュタスク失敗", e),
    };

    super::run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    if state.current_phase() == SeasonPhase::Frozen {
        return api_err(
            StatusCode::FORBIDDEN,
            "凍結フェーズ中は勢力を生成できません",
        );
    }

    let eff_max_ap = state.effective_max_ap();
    let rules = state.current_game_rules();
    let max_len = state.current_faction_name_max_len();
    let faction_count = payload.faction_count.unwrap_or(4).clamp(1, 32);
    let members_per_faction = payload.members_per_faction.unwrap_or(1).clamp(1, 5);
    if rules.faction_max_members > 0 && members_per_faction > usize::from(rules.faction_max_members) {
        return api_err(StatusCode::BAD_REQUEST, "勢力の人数上限を超えます");
    }
    let initial_ap = payload
        .initial_ap
        .unwrap_or(eff_max_ap)
        .clamp(0, eff_max_ap);
    let place_initial_core = payload.place_initial_core.unwrap_or(true) && rules.initial_core_quota > 0;

    let season_id = state.current_season_id();
    let now = crate::db::now_rfc3339();

    // 初期中核を盤面の空き陸地にランダム配置（先に候補座標のみ選定し、DB コミット後に盤面へ反映する）
    #[inline]
    fn is_seedable_open_land(c: crate::board::Cell) -> bool {
        c.is_land() && c.faction_id == 0 && (c.old_core_faction == 0 || c.old_core_ttl() == 0)
    }

    // action_mutex で盤面を固定している間に、書き込みTXの開始前に探索する。
    let seed_coords = if place_initial_core {
        let board = Arc::clone(&state.board);
        match tokio::task::spawn_blocking(move || {
            let board = board.read();
            let mut rng = rand::thread_rng();
            let mut coords = Vec::new();
            let mut fallback = 0..board.cells.len();
            for _ in 0..faction_count {
                let available = |idx: usize| {
                    let pos = (idx % board.width, idx / board.width);
                    (is_seedable_open_land(board.cells[idx]) && !coords.contains(&pos)).then_some(pos)
                };
                let pos = (0..2000)
                    .find_map(|_| available(rng.gen_range(0..board.cells.len())))
                    .or_else(|| fallback.find_map(available));
                let Some(pos) = pos else { break };
                coords.push(pos);
            }
            coords
        }).await {
            Ok(coords) => coords,
            Err(e) => return api_internal_err("初期中核の配置候補探索失敗", e),
        }
    } else {
        Vec::new()
    };

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("デバッグ勢力生成TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }

    // トランザクション内で既存勢力の使用済みカラー・名前および既存ユーザー名を取得
    let existing_factions =
        match sqlx::query("SELECT name, color_id FROM factions WHERE season_id = ?")
            .bind(season_id)
            .fetch_all(&mut *tx)
            .await
        {
            Ok(rows) => rows,
            Err(e) => return api_internal_err("既存勢力一覧取得失敗", e),
        };

    let mut used_colors = [false; crate::palette::PALETTE_SIZE];
    let mut used_faction_names = std::collections::HashSet::new();
    for r in existing_factions {
        let cid: i64 = r.get("color_id");
        if (0..crate::palette::PALETTE_SIZE as i64).contains(&cid) {
            used_colors[cid as usize] = true;
        }
        used_faction_names.insert(r.get::<String, _>("name"));
    }

    let selected_colors: Vec<i64> = crate::palette::pick_distinct_color_ids(&mut used_colors, faction_count)
        .into_iter()
        .map(|c| c as i64)
        .collect();
    if selected_colors.is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            "使用可能な勢力カラー（最大256色）に空きがありません",
        );
    }

    let existing_users = match sqlx::query("SELECT username FROM users")
        .fetch_all(&mut *tx)
        .await
    {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("既存ユーザー一覧取得失敗", e),
    };
    let mut used_usernames: std::collections::HashSet<String> = existing_users
        .into_iter()
        .map(|r| r.get::<String, _>("username"))
        .collect();

    let mut created_factions = Vec::new();
    let mut faction_seq = 1usize;

    for &color_id in &selected_colors {
        let faction_name = loop {
            let suffix = faction_seq.to_string();
            let suffix_len = suffix.chars().count();
            if suffix_len > max_len {
                let _ = tx.rollback().await;
                return api_err(
                    StatusCode::BAD_REQUEST,
                    "勢力名最大文字数の制約によりデバッグ勢力名を生成できません",
                );
            }
            let prefix: String = "デバッグ勢力".chars().take(max_len - suffix_len).collect();
            let candidate = format!("{}{}", prefix, suffix);
            if !used_faction_names.contains(&candidate) {
                break candidate;
            }
            faction_seq += 1;
        };
        used_faction_names.insert(faction_name.clone());

        let mut member_ids = Vec::with_capacity(members_per_faction);
        let mut member_names = Vec::with_capacity(members_per_faction);

        for m in 1..=members_per_faction {
            let mut u_suffix = 0usize;
            let username = loop {
                let candidate = if u_suffix == 0 {
                    format!("dbg_f{}_p{}", faction_seq, m)
                } else {
                    format!("dbg_f{}_p{}_{}", faction_seq, m, u_suffix)
                };
                if !used_usernames.contains(&candidate) {
                    used_usernames.insert(candidate.clone());
                    break candidate;
                }
                u_suffix += 1;
            };

            let u_res = sqlx::query(
                "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, ?, ?, 0, ?)",
            )
            .bind(&username)
            .bind(&pw_hash)
            .bind(initial_ap)
            .bind(&now)
            .execute(&mut *tx)
            .await;

            let uid = match u_res {
                Ok(r) => r.last_insert_rowid(),
                Err(e) => return api_internal_err("デバッグユーザー作成失敗", e),
            };
            member_ids.push(uid);
            member_names.push(username);
        }

        let leader_uid = member_ids[0];
        let f_res = sqlx::query(
            "INSERT INTO factions (season_id, name, color_id, leader_user_id, allow_member_recolor, created_at) VALUES (?, ?, ?, ?, 1, ?)",
        )
        .bind(season_id)
        .bind(&faction_name)
        .bind(color_id)
        .bind(leader_uid)
        .bind(&now)
        .execute(&mut *tx)
        .await;

        let fid = match f_res {
            Ok(r) => r.last_insert_rowid(),
            Err(e) => return api_internal_err("デバッグ勢力作成失敗", e),
        };

        if fid <= 0 || fid > crate::board::MAX_FACTION_ID as i64 {
            let _ = tx.rollback().await;
            return api_err(
                StatusCode::BAD_REQUEST,
                "勢力IDの上限に達したため新規作成できません",
            );
        }

        if let Err(e) = crate::db::upsert_faction_history_tx(
            &mut tx,
            season_id,
            fid,
            &faction_name,
            color_id,
        )
        .await
        {
            return api_internal_err("デバッグ勢力履歴登録失敗", e);
        }

        for &uid in &member_ids {
            if let Err(e) = sqlx::query(
                r#"
                INSERT INTO faction_members
                (faction_id, user_id, is_vice_leader, joined_at)
                VALUES (?, ?, 0, ?)
                "#,
            )
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&mut *tx)
            .await
            {
                return api_internal_err("デバッグ勢力メンバー登録失敗", e);
            }

            if let Err(e) = sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
                .bind(fid)
                .bind(uid)
                .execute(&mut *tx)
                .await
            {
                return api_internal_err("デバッグユーザー勢力更新失敗", e);
            }
        }

        created_factions.push((fid, faction_name, color_id, member_names, leader_uid));
        faction_seq += 1;
    }

    let placed_plans: Vec<_> = created_factions.iter().zip(seed_coords)
        .map(|(&(fid, _, color, _, leader), (x, y))| {
            (fid, color, x, y, u32::try_from(leader).unwrap_or(0))
        }).collect();
    if place_initial_core {
        for &(fid, _, _, _, _) in &placed_plans {
            if let Err(e) = sqlx::query(
                "UPDATE factions SET initial_core_used = 1, territory_count = 1, core_count = 1, ever_had_territory = 1 WHERE id = ?",
            )
            .bind(fid)
            .execute(&mut *tx)
            .await
            {
                return api_internal_err("デバッグ勢力初期中核DB更新失敗", e);
            }
        }
    }

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, 0, "管理者", 0, "system", &format!(
            "デバッグ勢力を {} 件一括生成した（初期中核配置 {} 件）",
            created_factions.len(),
            placed_plans.len()
        )),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    // 初期中核配置分のチャンク変更を同一トランザクションへ原子的に含める
    let (cell_diffs, seed_saved_cids, placed_coords, painter_diffs, painter_saved_cids) =
        if !placed_plans.is_empty() {
            let board = Arc::clone(&state.board);
            let prepared = tokio::task::spawn_blocking(move || {
                let board = board.read();
                let mut diffs = Vec::new();
                let mut coords = Vec::new();
                let mut p_diffs = Vec::new();
                for &(fid, color_id, cx, cy, leader_uid_u32) in &placed_plans {
                    let idx = board.idx(cx, cy);
                    let mut cell = board.cells[idx];
                    if is_seedable_open_land(cell) {
                        cell.faction_id = fid as u16;
                        cell.color_id = color_id as u8;
                        cell.layers = 1;
                        cell.set_core(true);
                        cell.set_assimilation_ticks(0);
                        cell.old_core_faction = 0;
                        cell.set_old_core_ttl(0);
                        diffs.push((cx as u16, cy as u16, cell));
                        coords.push((fid, cx, cy));
                        if leader_uid_u32 != 0 {
                            p_diffs.push((cx as u16, cy as u16, leader_uid_u32));
                        }
                    }
                }
                let payloads = board.extract_chunks_bytes_with_diffs(&diffs);
                let p_payloads = board.extract_painter_chunks_bytes_with_diffs(&p_diffs);
                (diffs, coords, payloads, p_diffs, p_payloads)
            }).await;
            let (diffs, coords, chunk_payloads, p_diffs, p_payloads) = match prepared {
                Ok(result) => result,
                Err(e) => return api_internal_err("初期中核のチャンク抽出失敗", e),
            };
            let cids: Vec<usize> = chunk_payloads.iter().map(|(c, _)| *c).collect();
            let p_cids: Vec<usize> = p_payloads.iter().map(|(c, _)| *c).collect();
            if let Err(e) = crate::db::save_chunks_in_tx(&mut tx, season_id, &chunk_payloads).await
            {
                return api_internal_err("デバッグ勢力初期中核チャンク保存失敗", e);
            }
            if let Err(e) =
                crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &p_payloads).await
            {
                return api_internal_err("デバッグ勢力塗りプレイヤーチャンク保存失敗", e);
            }
            (diffs, cids, coords, p_diffs, p_cids)
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };

    if let Err(e) = tx.commit().await {
        return api_internal_err("デバッグ勢力生成TXコミット失敗", e);
    }

    // DB コミット成功後にインメモリ盤面へ反映し、同一ロック内でバージョンを進行する
    let start_ver = if !cell_diffs.is_empty() {
        let mut board = state.board.write();
        board.apply_cell_diffs_in_place(&cell_diffs);
        if !painter_diffs.is_empty() {
            board.apply_painter_diffs_in_place(&painter_diffs, &painter_saved_cids);
        }
        board.mark_index_dirty_ids(&seed_saved_cids);
        board.clear_chunk_dirty_ids(&seed_saved_cids);
        let chunk_count = cell_diffs.chunks(4000).len().max(1) as u64;
        Some(state.bump_board_version_n(chunk_count).0)
    } else {
        None
    };

    if start_ver.is_some() {
        state.bump_encirclement_port_seas_version();
        state.clear_snapshot_cache();
    }
    state.invalidate_factions_cache();

    for (fid, name, color_id, _, _) in &created_factions {
        let event = serde_json::json!({
            "type": "faction_created",
            "faction_id": fid,
            "name": name,
            "color_id": color_id,
        });
        state.broadcast_event_frame(encode_event_json(&event.to_string()));
    }

    if let Some(start_ver) = start_ver {
        for (i, chunk) in cell_diffs.chunks(4000).enumerate() {
            let ver = start_ver + i as u64;
            state.broadcast_diff_frame(crate::protocol::encode_cell_diff_batch(ver, chunk));
        }
    }

    let summary: Vec<serde_json::Value> = created_factions
        .into_iter()
        .map(|(fid, name, color_id, members, _)| {
            serde_json::json!({
                "id": fid,
                "name": name,
                "color_id": color_id,
                "members": members,
            })
        })
        .collect();

    tracing::warn!(
        "管理者監査ログ: admin_id={} がデバッグ勢力一括生成を実行 (created_count={}, placed_cores={})",
        admin_id,
        summary.len(),
        placed_coords.len()
    );

    Json(serde_json::json!({
        "ok": true,
        "created_count": summary.len(),
        "placed_cores": placed_coords.len(),
        "generated_password": generated_password,
        "factions": summary,
    }))
    .into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct AdminImpersonatePayload {
    pub user_id: i64,
}

pub async fn admin_debug_impersonate(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminImpersonatePayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    if !state.config.dev_mode {
        return api_err(StatusCode::FORBIDDEN, "開発モードが無効です");
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();

    let old_cookie_tok = extract_cookie(&headers, "seiryokuzu_session");
    let target_user_id = payload.user_id;
    run_uncancellable_mutation(async move {
        let _action_guard = state.action_mutex.lock().await;
        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("代理ログインTX開始失敗", e),
        };
        if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
            return resp;
        }

        let profile = match auth_api::load_user_profile_in_tx(&state, &mut tx, target_user_id).await {
            Ok(p) => p,
            Err(resp) if resp.status() == StatusCode::UNAUTHORIZED => {
                return api_err(StatusCode::NOT_FOUND, "指定されたユーザーが見つかりません");
            }
            Err(resp) => return resp,
        };
        let (token, cookie) = match rotate_session(&state, tx, SessionOwner::Impersonation(target_user_id), old_cookie_tok).await {
            Ok(session) => session,
            Err(response) => return response,
        };

        tracing::warn!(
            "管理者監査ログ: admin_id={} が user_id={} ({}) への代理ログインを実行",
            admin_id,
            target_user_id,
            profile.username
        );

        let mut resp = Json(serde_json::json!({
            "ok": true,
            "user": profile.with_session(&token),
        }))
        .into_response();
        if let Ok(hv) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, hv);
        }
        resp
    })
    .await
}

#[derive(Deserialize)]
pub struct AdminGrantApPayload {
    pub user_id: Option<i64>,
    pub amount: i64,
    pub mode: Option<String>, // "set" | "add"
    #[serde(default)]
    pub operation_id: Option<String>,
}

const ADMIN_AP_OP_RETENTION_SECS: i64 = 7 * 24 * 60 * 60;

fn normalize_admin_ap_operation_id(raw: Option<&str>) -> Result<Option<String>, Response> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "operation_id は 1..128 文字の印字可能な ASCII で指定してください",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

pub async fn admin_debug_grant_ap(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminGrantApPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();

    let (is_add, mode_str) = match payload.mode.as_deref() {
        None | Some("set") => (false, "set"),
        Some("add") => (true, "add"),
        Some(_) => {
            return api_err(
                StatusCode::BAD_REQUEST,
                "mode は 'set' または 'add' を指定してください",
            );
        }
    };
    let operation_id = match normalize_admin_ap_operation_id(payload.operation_id.as_deref()) {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::run_uncancellable_mutation(async move {
    // max_ap の読取と AP 更新を action_mutex 内で直列化する
    let _action_guard = state.action_mutex.lock().await;
    let season_id = state.current_season_id();
    let max_ap = state.effective_max_ap();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("管理者AP付与TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }

    if let Some(op_id) = operation_id.as_deref() {
        let existing: Option<(Option<i64>, String, i64, String)> = match sqlx::query_as(
            "SELECT target_user_id, mode, amount, response_json FROM admin_ap_grant_ops WHERE operation_id = ?",
        )
        .bind(op_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("管理者AP操作ID照会失敗", e),
        };
        if let Some((stored_uid, stored_mode, stored_amount, stored_response_json)) = existing {
            if stored_uid != payload.user_id
                || stored_mode != mode_str
                || stored_amount != payload.amount
            {
                return api_err(
                    StatusCode::CONFLICT,
                    "同じ操作IDが異なる対象または増減値で再利用されました",
                );
            }
            let mut val: serde_json::Value = match serde_json::from_str(&stored_response_json) {
                Ok(v) => v,
                Err(e) => return api_internal_err("管理者AP確定結果復元失敗", e),
            };
            if let Some(obj) = val.as_object_mut() {
                obj.insert("replayed".into(), serde_json::Value::Bool(true));
            }
            return Json(val).into_response();
        }
    }

    let now_unix = Utc::now().timestamp();

    if let Some(uid) = payload.user_id {
        let clamped_delta = payload.amount.clamp(-max_ap, max_ap);
        let row = if is_add {
            if clamped_delta >= 0 {
                sqlx::query("UPDATE users SET ap = MAX(ap, MIN(?, ap + ?)) WHERE id = ? RETURNING ap, username, faction_id")
                    .bind(max_ap)
                    .bind(clamped_delta)
                    .bind(uid)
                    .fetch_optional(&mut *tx)
                    .await
            } else {
                sqlx::query("UPDATE users SET ap = MAX(0, ap + ?) WHERE id = ? RETURNING ap, username, faction_id")
                    .bind(clamped_delta)
                    .bind(uid)
                    .fetch_optional(&mut *tx)
                    .await
            }
        } else {
            let target = payload.amount.clamp(0, max_ap);
            sqlx::query("UPDATE users SET ap = ? WHERE id = ? RETURNING ap, username, faction_id")
                .bind(target)
                .bind(uid)
                .fetch_optional(&mut *tx)
                .await
        };
        let (next_ap, uname, raw_fid): (i64, String, i64) = match row {
            Ok(Some(r)) => (r.get("ap"), r.get("username"), r.get("faction_id")),
            Ok(None) => return api_err(StatusCode::NOT_FOUND, "ユーザーが見つかりません"),
            Err(e) => return api_internal_err("管理者AP付与失敗", e),
        };
        let ufid: i64 = if raw_fid > 0 {
            match sqlx::query_scalar("SELECT COALESCE((SELECT id FROM factions WHERE id = ? AND season_id = ?), 0)")
                .bind(raw_fid)
                .bind(season_id)
                .fetch_one(&mut *tx)
                .await
            {
                Ok(id) => id,
                Err(e) => return api_internal_err("ユーザー勢力確認失敗", e),
            }
        } else {
            0
        };
        let log_summary = if is_add {
            format!("管理者により AP が {:+} 変更された（現在: {} AP）", clamped_delta, next_ap)
        } else {
            format!("管理者により AP が {} AP に設定された", next_ap)
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &uname, ufid, "ap", &log_summary),
        ).await {
            return api_internal_err("行動ログ記録失敗", e);
        }
        let response_body = serde_json::json!({ "ok": true, "updated_count": 1, "ap": next_ap });
        if let Some(op_id) = operation_id.as_deref() {
            if let Err(e) = sqlx::query(
                "INSERT INTO admin_ap_grant_ops (operation_id, admin_id, target_user_id, mode, amount, response_json, created_at_unix) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(op_id)
            .bind(&admin_id)
            .bind(Some(uid))
            .bind(mode_str)
            .bind(payload.amount)
            .bind(response_body.to_string())
            .bind(now_unix)
            .execute(&mut *tx)
            .await
            {
                return api_internal_err("管理者AP操作ID記録失敗", e);
            }
            let _ = sqlx::query("DELETE FROM admin_ap_grant_ops WHERE created_at_unix < ?")
                .bind(now_unix - ADMIN_AP_OP_RETENTION_SECS)
                .execute(&mut *tx)
                .await;
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("管理者AP付与TXコミット失敗", e);
        }
        tracing::warn!(
            "管理者監査ログ: admin_id={} が AP 変更を実行 (user_id={}, mode={}, amount={}, next_ap={})",
            admin_id,
            uid,
            mode_str,
            if is_add { clamped_delta } else { payload.amount },
            next_ap
        );
        let ap_version = state
            .user_ap_sync_seq
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let ap_event = serde_json::json!({
            "type": "ap_granted",
            "ap": next_ap,
            "ap_version": ap_version,
            "mode": mode_str,
            "delta": if is_add { Some(clamped_delta) } else { None },
        });
        state.send_event_to_user(uid, encode_event_json(&ap_event.to_string()));
        Json(response_body).into_response()
    } else if is_add {
        let delta = payload.amount.clamp(-max_ap, max_ap);
        let r = match if delta >= 0 {
            sqlx::query("UPDATE users SET ap = MAX(ap, MIN(?, ap + ?))")
                .bind(max_ap)
                .bind(delta)
                .execute(&mut *tx)
                .await
        } else {
            sqlx::query("UPDATE users SET ap = MAX(0, ap + ?)")
                .bind(delta)
                .execute(&mut *tx)
                .await
        } {
            Ok(r) => r,
            Err(e) => return api_internal_err("管理者全体AP付与失敗", e),
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "管理者", 0, "ap", &format!("全プレイヤーの AP を {:+} 変更した", delta)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
        let response_body = serde_json::json!({
            "ok": true,
            "updated_count": r.rows_affected(),
            "delta": delta,
        });
        if let Some(op_id) = operation_id.as_deref() {
            if let Err(e) = sqlx::query(
                "INSERT INTO admin_ap_grant_ops (operation_id, admin_id, target_user_id, mode, amount, response_json, created_at_unix) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(op_id)
            .bind(&admin_id)
            .bind(Option::<i64>::None)
            .bind(mode_str)
            .bind(payload.amount)
            .bind(response_body.to_string())
            .bind(now_unix)
            .execute(&mut *tx)
            .await
            {
                return api_internal_err("管理者AP操作ID記録失敗", e);
            }
            let _ = sqlx::query("DELETE FROM admin_ap_grant_ops WHERE created_at_unix < ?")
                .bind(now_unix - ADMIN_AP_OP_RETENTION_SECS)
                .execute(&mut *tx)
                .await;
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("管理者全体AP付与TXコミット失敗", e);
        }
        tracing::warn!(
            "管理者監査ログ: admin_id={} が全体 AP 加算を実行 (delta={}, updated_count={})",
            admin_id,
            delta,
            r.rows_affected()
        );
        let now = Utc::now();
        state.broadcast_tick_sync(
            state.phase_at(now),
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
        let ap_version = state
            .user_ap_sync_seq
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let ap_event = serde_json::json!({
            "type": "ap_granted",
            "all": true,
            "ap_version": ap_version,
            "mode": "add",
            "delta": delta,
        });
        state.broadcast_event_frame(encode_event_json(&ap_event.to_string()));
        Json(response_body).into_response()
    } else {
        let target = payload.amount.clamp(0, max_ap);
        let r = match sqlx::query("UPDATE users SET ap = ?")
            .bind(target)
            .execute(&mut *tx)
            .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("管理者全体AP付与失敗", e),
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, 0, "管理者", 0, "ap", &format!("全プレイヤーの AP を {} AP に設定した", target)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
        let response_body = serde_json::json!({
            "ok": true,
            "updated_count": r.rows_affected(),
            "ap": target,
        });
        if let Some(op_id) = operation_id.as_deref() {
            if let Err(e) = sqlx::query(
                "INSERT INTO admin_ap_grant_ops (operation_id, admin_id, target_user_id, mode, amount, response_json, created_at_unix) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(op_id)
            .bind(&admin_id)
            .bind(Option::<i64>::None)
            .bind(mode_str)
            .bind(payload.amount)
            .bind(response_body.to_string())
            .bind(now_unix)
            .execute(&mut *tx)
            .await
            {
                return api_internal_err("管理者AP操作ID記録失敗", e);
            }
            let _ = sqlx::query("DELETE FROM admin_ap_grant_ops WHERE created_at_unix < ?")
                .bind(now_unix - ADMIN_AP_OP_RETENTION_SECS)
                .execute(&mut *tx)
                .await;
        }
        if let Err(e) = tx.commit().await {
            return api_internal_err("管理者全体AP設定TXコミット失敗", e);
        }
        tracing::warn!(
            "管理者監査ログ: admin_id={} が全体 AP 設定を実行 (ap={}, updated_count={})",
            admin_id,
            target,
            r.rows_affected()
        );
        let now = Utc::now();
        state.broadcast_tick_sync(
            state.phase_at(now),
            state.tick_number_at(now),
            crate::protocol::AP_UNCHANGED,
            state.next_refill_unix_at(now),
            season_id,
        );
        let ap_version = state
            .user_ap_sync_seq
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let ap_event = serde_json::json!({
            "type": "ap_granted",
            "all": true,
            "ap_version": ap_version,
            "mode": "set",
            "ap": target,
        });
        state.broadcast_event_frame(encode_event_json(&ap_event.to_string()));
        Json(response_body).into_response()
    }
    }).await
}

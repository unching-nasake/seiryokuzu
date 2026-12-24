use super::*;

#[derive(Deserialize)]
pub struct AdminRegenerateMapPayload {
    /// 旧クライアントは未送信。確認時の盤面と一致する場合だけ適用する。
    pub entity_generation: Option<String>,
    pub width: usize,
    pub height: usize,
    pub land_ratio_pct: u32,
    pub continent_ratio_pct: u32,
    pub max_island_count: Option<u32>,
    pub max_lake_count: Option<u32>,
    #[serde(default = "crate::map_gen::default_lake_area_pct")]
    pub max_lake_area_pct: u32,
    pub seed: Option<u64>,
    #[serde(default)]
    pub require_empty_users: bool,
}

pub(in crate::api) fn board_changed_response() -> Response {
    api_err_with_code(
        StatusCode::CONFLICT,
        "entity_generation_mismatch",
        "盤面が切り替わりました。最新の盤面を確認してから操作してください",
    )
}

pub async fn admin_regenerate_map(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminRegenerateMapPayload>,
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

    let seed = payload
        .seed
        .unwrap_or_else(|| rand::thread_rng().gen_range(1..=(1u64 << 50)));
    let max_island_count = if payload.continent_ratio_pct >= 100 {
        None
    } else {
        payload.max_island_count
    };
    let params = MapGenParams {
        width: payload.width,
        height: payload.height,
        land_ratio_pct: payload.land_ratio_pct,
        continent_ratio_pct: payload.continent_ratio_pct,
        max_island_count,
        max_lake_count: payload.max_lake_count,
        max_lake_area_pct: payload.max_lake_area_pct,
        seed,
    };

    if let Err(msg) = params.validate() {
        return api_err(StatusCode::BAD_REQUEST, msg);
    }

    if payload.entity_generation.is_none() {
        return board_changed_response();
    }
    let require_empty_users = payload.require_empty_users;
    run_uncancellable_mutation(async move {
        if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
            return resp;
        }
        match state
            .regenerate_map_with_guard_and_session(
                params, require_empty_users, payload.entity_generation.as_deref(), &admin_session,
            )
            .await
        {
            Ok(applied) => {
                let (applied_w, applied_h) = (applied.width, applied.height);
                tracing::warn!(
                    "管理者監査ログ: admin_id={} がマップ再生成を実行 (size={}x{}, land_ratio_pct={}, continent_ratio_pct={}, max_island_count={:?}, max_lake_count={:?}, max_lake_area_pct={}, seed={})",
                    admin_id,
                    applied_w,
                    applied_h,
                    applied.land_ratio_pct,
                    applied.continent_ratio_pct,
                    applied.max_island_count,
                    applied.max_lake_count,
                    applied.max_lake_area_pct,
                    applied.seed
                );
                Json(serde_json::json!({
                    "ok": true,
                    "board_width": applied_w,
                    "board_height": applied_h,
                    "map_params": applied,
                }))
                .into_response()
            }
            Err(crate::state::RegenerateMapError::BoardChanged) => board_changed_response(),
            Err(crate::state::RegenerateMapError::UsersExist(count)) => api_err(
                StatusCode::CONFLICT,
                format!(
                    "登録済みアカウントが {} 件存在するため、確認なしでマップを再生成できません。画面を更新して確認のうえ再実行してください",
                    count
                ),
            ),
            Err(crate::state::RegenerateMapError::AuthFailed(auth_err)) => auth_err.into_response(),
            Err(crate::state::RegenerateMapError::Other(msg)) => {
                tracing::error!("マップ再生成失敗: {}", msg);
                api_err(StatusCode::INTERNAL_SERVER_ERROR, "マップ再生成に失敗しました")
            }
        }
    })
    .await
}

pub async fn admin_set_phase(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<DevPhasePayload>,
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
    let next_ov = if payload.phase == "auto" {
        None
    } else if let Some(p) = SeasonPhase::from_str_name(&payload.phase) {
        Some(p)
    } else {
        return api_err(StatusCode::BAD_REQUEST, "無効なフェーズ指定です");
    };
    let (phase, prep_auto_start_at) = match apply_phase_override_change_with_session(
        &state, next_ov, admin_session, payload.entity_generation,
    ).await {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    tracing::warn!(
        "管理者監査ログ: admin_id={} がフェーズ変更を実行 (phase={})",
        admin_id,
        payload.phase
    );

    Json(serde_json::json!({
        "ok": true,
        "phase": phase,
        "phase_override": next_ov,
        "prep_auto_start_at": prep_auto_start_at,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct AdminTriggerTickPayload {
    pub expected_season_id: i64,
    pub entity_generation: String,
    pub expected_tick_number: Option<u32>,
    pub expected_max_ticks: Option<u32>,
    #[serde(default)]
    pub lookup_only: bool,
}

pub async fn admin_trigger_tick(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    payload: Option<Json<AdminTriggerTickPayload>>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let Some(Json(payload)) = payload else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "盤面の世代情報が不足しているため手動ティックを中止しました。画面を再取得して状態を確認してください",
        );
    };
    if payload.entity_generation.trim().is_empty() {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "盤面の世代情報が不足しているため手動ティックを中止しました。画面を再取得して状態を確認してください",
        );
    }
    let board_guard = crate::state::tick_exec::ManualTickBoardGuard {
        expected_season_id: payload.expected_season_id,
        entity_generation: payload.entity_generation,
        expected_tick_number: payload.expected_tick_number,
        expected_max_ticks: payload.expected_max_ticks,
        lookup_only: payload.lookup_only,
    };
    let op_id = match headers.get("x-idempotency-key") {
        None => None,
        Some(value) => {
            let Ok(raw) = value.to_str() else {
                return api_err(StatusCode::BAD_REQUEST, "操作IDが不正です");
            };
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > 128
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
            {
                return api_err(StatusCode::BAD_REQUEST, "操作IDが不正です");
            }
            Some(trimmed.to_string())
        }
    };
    let admin_id = admin_session.admin_id.clone();
    run_uncancellable_mutation(async move {
        match state
            .execute_manual_tick_with_guard_and_session(
                op_id,
                Some(&board_guard),
                Some(&admin_session),
            )
            .await
        {
            Ok(result) => {
                let action = if result.replayed { "確定結果を再照合" } else { "実行" };
                tracing::warn!(
                    "管理者監査ログ: admin_id={} が手動ティックを{} (tick_number={})",
                    admin_id, action, result.summary.tick_number
                );
                Json(result).into_response()
            }
            Err(e) if crate::state::tick_exec::parse_admin_auth_err(&e).is_some() => {
                crate::state::tick_exec::parse_admin_auth_err(&e)
                    .unwrap()
                    .into_response()
            }
            Err(e) if crate::state::tick_exec::is_manual_tick_board_mismatch_err(&e) => {
                api_err_with_code(
                    StatusCode::CONFLICT,
                    "entity_generation_mismatch",
                    "盤面またはシーズンが変更されているため手動ティックを中止しました。画面を再取得して状態を確認してください",
                )
            }
            Err(e) if e == crate::state::tick_exec::MANUAL_TICK_HISTORY_UNAVAILABLE => {
                api_err_with_code(StatusCode::SERVICE_UNAVAILABLE, "tick_history_unavailable", e)
            }
            Err(e) if e == crate::state::tick_exec::MANUAL_TICK_PENDING => {
                api_err_with_code(StatusCode::CONFLICT, "scheduled_tick_pending", e)
            }
            Err(e) if e == crate::state::tick_exec::MANUAL_TICK_CHANGED => {
                api_err_with_code(StatusCode::CONFLICT, "tick_changed", e)
            }
            Err(e) if e == crate::state::tick_exec::MANUAL_TICK_NOT_FOUND => {
                api_err_with_code(StatusCode::CONFLICT, "tick_not_found", e)
            }
            Err(e) if e.contains("凍結フェーズ") || e.contains("準備フェーズ") => {
                api_err(StatusCode::FORBIDDEN, e)
            }
            Err(e) => api_internal_err("管理者ティック実行失敗", e),
        }
    })
    .await
}

pub async fn admin_capture_timelapse(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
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
    // 従来の本文なしの要求にも対応し、指定がある場合だけロック内で撮影対象を照合する。
    let expected_generation = match headers.get("x-expected-entity-generation") {
        Some(value) => match value.to_str() {
            Ok(value) if !value.trim().is_empty() => Some(value.to_owned()),
            _ => return api_err(StatusCode::BAD_REQUEST, "撮影対象の盤面世代が不正です"),
        },
        None => None,
    };
    let operation_id = match headers.get("x-idempotency-key") {
        None => None,
        Some(value) => {
            let Ok(raw) = value.to_str() else {
                return api_err(StatusCode::BAD_REQUEST, "X-Idempotency-Key の形式が不正です");
            };
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > 128
                || !trimmed.bytes().all(|b| b.is_ascii_graphic())
            {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    "X-Idempotency-Key は 1..128 文字の印字可能な ASCII で指定してください",
                );
            }
            Some(trimmed.to_owned())
        }
    };
    run_uncancellable_mutation(async move {
        if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
            return resp;
        }
        // 既に確定済みの同じ操作IDならクールダウン消費や再撮影を行わず記録済みの結果を返す
        if let Some(op_id) = operation_id.as_deref() {
            let existing: Option<(String, String, i64)> = match sqlx::query_as(
                "SELECT admin_id, entity_generation, tick_number FROM admin_timelapse_capture_ops WHERE operation_id = ?",
            )
            .bind(op_id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(row) => row,
                Err(e) => return api_internal_err("タイムラプス撮影操作履歴確認失敗", e),
            };
            if let Some((saved_admin, saved_gen, saved_tick)) = existing {
                if saved_admin != admin_id
                    || expected_generation
                        .as_deref()
                        .is_some_and(|g| g != saved_gen)
                {
                    return api_err_with_code(
                        StatusCode::CONFLICT,
                        "operation_id_conflict",
                        "同じ操作IDが異なる内容・世代・管理者の撮影に既に使用されています",
                    );
                }
                return Json(serde_json::json!({
                    "ok": true,
                    "tick_number": saved_tick.max(0) as u32,
                    "replayed": true,
                }))
                .into_response();
            }
        }
        let (prev_cooldown, started) = {
            let mut cd = state.timelapse_manual_cooldown.lock();
            if let Some(last_at) = *cd {
                let elapsed = last_at.elapsed();
                if elapsed < std::time::Duration::from_secs(TIMELAPSE_MANUAL_COOLDOWN_SECS) {
                    let remain = TIMELAPSE_MANUAL_COOLDOWN_SECS.saturating_sub(elapsed.as_secs());
                    return api_err(
                        StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "タイムラプス手動撮影は{}秒に1回までです（残り約{}秒）",
                            TIMELAPSE_MANUAL_COOLDOWN_SECS,
                            remain.max(1)
                        ),
                    );
                }
            }
            let prev = *cd;
            let started = std::time::Instant::now();
            *cd = Some(started);
            (prev, started)
        };
        let result = state
            .capture_timelapse_frame_current_with_op(
                Some(&admin_session),
                expected_generation.as_deref(),
                operation_id.as_deref(),
            )
            .await;
        if !matches!(result, Ok(Some((_, false)))) {
            restore_capture_cooldown(&mut state.timelapse_manual_cooldown.lock(), started, prev_cooldown);
        }
        match result {
            Ok(Some((tick_num, replayed))) => {
                if !replayed {
                    tracing::warn!(
                        "管理者監査ログ: admin_id={} がタイムラプス手動撮影を実行 (tick_number={})",
                        admin_id,
                        tick_num
                    );
                }
                Json(serde_json::json!({
                    "ok": true,
                    "tick_number": tick_num,
                    "replayed": replayed,
                }))
                .into_response()
            }
            Ok(None) => {
                api_err(StatusCode::CONFLICT, "盤面の切り替えまたは新しい撮影により保存できませんでした。再撮影してください")
            }
            Err(e) if e.starts_with("409:") => {
                api_err_with_code(
                    StatusCode::CONFLICT,
                    "operation_id_conflict",
                    e.trim_start_matches("409:"),
                )
            }
            Err(e) if crate::state::tick_exec::parse_admin_auth_err(&e).is_some() => {
                crate::state::tick_exec::parse_admin_auth_err(&e)
                    .unwrap()
                    .into_response()
            }
            Err(e) => {
                api_internal_err("タイムラプス手動撮影失敗", e)
            }
        }
    })
    .await
}

/// オンライン DB バックアップファイル一覧を返す（管理者認証必須）
pub async fn admin_list_db_backups(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    if let Err(response) = resolve_admin(&state, &headers).await {
        return response;
    }
    let owner_id = match crate::db::load_backup_owner_id(&state.pool).await {
        Ok(id) => id,
        Err(e) => return api_internal_err("バックアップ所有元ID取得失敗", e),
    };
    let backup_dir = state.config.backup_dir.clone();
    let db_path = state.config.db_path.clone();
    let explicit_deploy_id = state.config.backup_instance_id.clone();
    let list_res = tokio::task::spawn_blocking(move || {
        let backups = match owner_id.as_deref() {
            Some(id) => crate::db::list_backups_for_owner(
                &backup_dir,
                &db_path,
                id,
                explicit_deploy_id.as_deref(),
            )?,
            None => Vec::new(),
        };
        let (unverified_legacy_backups, legacy_warning) = crate::db::list_unverified_legacy_backups(
            &backup_dir,
            &db_path,
            owner_id.as_deref(),
            explicit_deploy_id.as_deref(),
        )?;
        Ok::<_, String>((backups, unverified_legacy_backups, legacy_warning))
    })
    .await;
    match list_res {
        Ok(Ok((backups, unverified_legacy_backups, legacy_warning))) => Json(serde_json::json!({
            "ok": true,
            "backup_dir": state.config.backup_dir.display().to_string(),
            "interval_hours": state.config.backup_interval_hours,
            "keep_count": state.config.backup_keep_count,
            "auto_prune_enabled": cfg!(unix),
            "auto_prune_disabled_reason": crate::db::auto_prune_unsupported_reason(),
            "manual_prune_required": !cfg!(unix),
            "backups": backups,
            "unverified_legacy_backups": unverified_legacy_backups,
            "legacy_warning": legacy_warning,
        }))
        .into_response(),
        Ok(Err(e)) => api_internal_err("バックアップ一覧取得失敗", e),
        Err(e) => api_internal_err("バックアップ一覧取得タスク失敗", e),
    }
}

/// オンライン DB バックアップを手動作成する（管理者認証必須・30秒クールダウン付き）
pub async fn admin_create_db_backup(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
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
    if state.config.db_path == std::path::Path::new(":memory:") {
        return api_err(
            StatusCode::BAD_REQUEST,
            "インメモリ DB ではファイルバックアップを作成できません",
        );
    }

    run_uncancellable_mutation(async move {
        #[cfg(test)]
        state.record_admin_lock_wait();
        let _backup_guard = state.db_backup_lock.lock().await;
        if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
            return resp;
        }
        if let Some(last_at) = *state.db_backup_cooldown.lock() {
            let elapsed = last_at.elapsed();
            if elapsed < std::time::Duration::from_secs(crate::state::DB_BACKUP_COOLDOWN_SECS) {
                let remain = crate::state::DB_BACKUP_COOLDOWN_SECS.saturating_sub(elapsed.as_secs());
                return api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "DBバックアップの作成は{}秒に1回までです（残り約{}秒）",
                        crate::state::DB_BACKUP_COOLDOWN_SECS,
                        remain.max(1)
                    ),
                );
            }
        }

        match state.create_db_backup_classified().await {
            Ok(outcome) => {
                *state.db_backup_cooldown.lock() = Some(std::time::Instant::now());
                let can_retry_rotation = outcome.can_retry_rotation();
                let partial_reason = outcome.partial_reason;
                let info = outcome.backup;
                if let Some(warning) = outcome.rotation_warning {
                    tracing::warn!(
                        "管理者監査ログ: admin_id={} がオンラインDBバックアップを作成したが後処理に失敗 (file={}, size_bytes={}, reason={:?}, warning={})",
                        admin_id,
                        info.filename,
                        info.size_bytes,
                        partial_reason,
                        warning
                    );
                    Json(serde_json::json!({
                        "ok": true,
                        "partial": true,
                        "partial_reason": partial_reason,
                        "can_retry_rotation": can_retry_rotation,
                        "backup": info,
                        "manual_prune_required": !cfg!(unix),
                        "auto_prune_removed_count": outcome.auto_prune_removed_count,
                        "auto_prune_applied": cfg!(unix) && partial_reason.is_none(),
                        "auto_prune_skipped_reason": crate::db::auto_prune_unsupported_reason(),
                        "warning": warning,
                    }))
                    .into_response()
                } else {
                    tracing::warn!(
                        "管理者監査ログ: admin_id={} がオンラインDBバックアップを作成 (file={}, size_bytes={})",
                        admin_id,
                        info.filename,
                        info.size_bytes
                    );
                    Json(serde_json::json!({
                        "ok": true,
                        "partial": false,
                        "can_retry_rotation": false,
                        "backup": info,
                        "manual_prune_required": !cfg!(unix),
                        "auto_prune_removed_count": outcome.auto_prune_removed_count,
                        "auto_prune_applied": cfg!(unix) && partial_reason.is_none(),
                        "auto_prune_skipped_reason": crate::db::auto_prune_unsupported_reason(),
                    }))
                    .into_response()
                }
            }
            Err(err) => {
                tracing::error!("オンラインDBバックアップ作成失敗: {err}");
                let (code, message) = match err {
                    crate::db::BackupCreateError::PrePublish(_) => (
                        "backup_pre_publish_failed",
                        "バックアップの公開前に失敗しました。新しいコピーは公開されていません。環境識別子・保存先とサーバーログを確認してください。",
                    ),
                    crate::db::BackupCreateError::PostPublish(_) => (
                        "backup_post_publish_failed",
                        "バックアップの公開後に失敗しました。未確定のコピーが残っている可能性があります。旧世代を残し、保存先とサーバーログを確認してください。",
                    ),
                };
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": message, "code": code })),
                )
                    .into_response()
            }
        }
    })
    .await
}

/// 新規バックアップコピーを作らず、古い世代の整理（ローテーション）だけを再試行する
pub async fn admin_rotate_db_backups(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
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
    if state.config.db_path == std::path::Path::new(":memory:") {
        return api_err(
            StatusCode::BAD_REQUEST,
            "インメモリ DB ではバックアップ整理を実行できません",
        );
    }
    if state.is_shutting_down() {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "サーバー終了処理中のためバックアップ整理を実行できません",
        );
    }
    run_uncancellable_mutation(async move {
        #[cfg(test)]
        state.record_admin_lock_wait();
        let _backup_guard = state.db_backup_lock.lock().await;
        if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
            return resp;
        }
        if state.is_shutting_down() {
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "サーバー終了処理中のためバックアップ整理を実行できません",
            );
        }
        #[cfg(test)]
        let test_hook = state.backup_rotate_test_hook.lock().take();
        #[cfg(test)]
        if let Some(hook) = test_hook {
            hook.entered_lock.notify_one();
            hook.release.notified().await;
        }
        match state.retry_db_backup_rotation().await {
            Ok(deleted) => {
                tracing::warn!(
                    "管理者監査ログ: admin_id={} がDBバックアップ世代整理のみ再試行 (deleted={})",
                    admin_id,
                    deleted
                );
                Json(serde_json::json!({ "ok": true, "deleted": deleted })).into_response()
            }
            Err(e) => api_internal_err("DBバックアップ世代整理の再試行失敗", e),
        }
    })
    .await
}

fn restore_capture_cooldown(
    current: &mut Option<std::time::Instant>,
    started: std::time::Instant,
    previous: Option<std::time::Instant>,
) {
    if *current == Some(started) {
        *current = previous;
    }
}

#[test]
fn failed_capture_preserves_later_reservation() {
    let started = std::time::Instant::now();
    let later = started + std::time::Duration::from_secs(TIMELAPSE_MANUAL_COOLDOWN_SECS);
    let mut current = Some(later);
    restore_capture_cooldown(&mut current, started, None);
    assert_eq!(current, Some(later));
    restore_capture_cooldown(&mut current, later, Some(started));
    assert_eq!(current, Some(started));
}

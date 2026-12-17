use super::*;

// ============================================================
// 管理者ページ用 API (デフォルト ID/Pass: admin / admin)
// ============================================================

/// Cookie 優先で管理者セッショントークンを取得（X-Admin-Token / Authorization フォールバック）
pub(super) fn extract_admin_token(headers: &HeaderMap) -> Option<String> {
    crate::auth::admin_session_token(headers).or_else(|| extract_bearer_token(headers))
}

/// 管理者トークンからクライアント照合用のセッション識別子を導出する（logout_id と同一）
pub(super) fn admin_session_id(token: &str) -> String {
    hash_session_token(&format!("admin-logout:{token}"))
}

#[derive(Clone, Debug)]
pub(crate) struct AdminSessionGuard {
    pub(crate) admin_id: String,
    pub(crate) token: String,
}

/// 管理者書き込み時の再認可エラー
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdminWriteAuthError {
    Unauthorized,
    Unavailable,
}

impl AdminWriteAuthError {
    pub(crate) fn into_response(self) -> Response {
        match self {
            Self::Unauthorized => api_err(
                StatusCode::UNAUTHORIZED,
                "管理者セッションが失効しました。再ログインしてください",
            ),
            Self::Unavailable => api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "管理者認証を確認できません。再試行してください",
            ),
        }
    }
}

pub(super) async fn resolve_admin(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    let unauthorized = || api_err(StatusCode::UNAUTHORIZED, "管理者ログインが必要です");
    let tok = extract_admin_token(headers).ok_or_else(unauthorized)?;
    state.resolve_active_admin_session(&tok).await
        .map_err(|_| api_err(StatusCode::SERVICE_UNAVAILABLE, "管理者認証を確認できません。再試行してください"))?
        .ok_or_else(unauthorized)
}

/// 更新系 API 用に管理者セッションを解決し、X-Admin-Session-Id 指定時は一致も検証する
#[allow(clippy::result_large_err)]
pub(in crate::api) async fn resolve_admin_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminSessionGuard, Response> {
    let unauthorized = || api_err(StatusCode::UNAUTHORIZED, "管理者ログインが必要です");
    let tok = extract_admin_token(headers).ok_or_else(unauthorized)?;
    if let Some(expected_id) = headers.get("x-admin-session-id") {
        if expected_id.as_bytes() != admin_session_id(&tok).as_bytes() {
            return Err(api_err_with_code(
                StatusCode::CONFLICT,
                "admin_session_changed",
                "管理者セッションが変わりました。画面を再確認してください",
            ));
        }
    }
    let admin_id = state
        .resolve_active_admin_session(&tok)
        .await
        .map_err(|_| {
            api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "管理者認証を確認できません。再試行してください",
            )
        })?
        .ok_or_else(unauthorized)?;
    #[cfg(test)]
    state.record_admin_auth_resolved();
    Ok(AdminSessionGuard {
        admin_id,
        token: tok,
    })
}

/// ロック取得後の更新トランザクション内で、同じ管理者セッションが現在も有効であることを再確認する（状態層向け）
pub(crate) async fn verify_admin_write_session_in_tx_status(
    conn: &mut sqlx::SqliteConnection,
    state: &AppState,
    session: &AdminSessionGuard,
) -> Result<(), AdminWriteAuthError> {
    if state.admin_password_hash.is_none() || session.admin_id != state.config.admin_id {
        return Err(AdminWriteAuthError::Unauthorized);
    }
    let tok_hash = hash_session_token(&session.token);
    let row: Option<(String, Option<i64>)> = sqlx::query_as(
        "SELECT admin_id, expires_at_unix FROM admin_sessions WHERE token = ?",
    )
    .bind(&tok_hash)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| AdminWriteAuthError::Unavailable)?;
    let Some((db_admin_id, Some(expires_at))) = row else {
        return Err(AdminWriteAuthError::Unauthorized);
    };
    if db_admin_id != session.admin_id || expires_at <= Utc::now().timestamp() {
        return Err(AdminWriteAuthError::Unauthorized);
    }
    Ok(())
}

/// ロック取得後の更新トランザクション内で、同じ管理者セッションが現在も有効であることを再確認する
#[allow(clippy::result_large_err)]
pub(in crate::api) async fn verify_admin_write_session_in_tx(
    conn: &mut sqlx::SqliteConnection,
    state: &AppState,
    session: &AdminSessionGuard,
) -> Result<(), Response> {
    verify_admin_write_session_in_tx_status(conn, state, session)
        .await
        .map_err(AdminWriteAuthError::into_response)
}

/// ロック取得後の確定境界（非TX操作用）で同じ管理者セッションの有効性を再確認する（状態層向け）
pub(crate) async fn verify_admin_write_session_status(
    state: &AppState,
    session: &AdminSessionGuard,
) -> Result<(), AdminWriteAuthError> {
    let active = state
        .resolve_active_admin_session(&session.token)
        .await
        .map_err(|_| AdminWriteAuthError::Unavailable)?;
    if active.as_deref() != Some(session.admin_id.as_str()) {
        return Err(AdminWriteAuthError::Unauthorized);
    }
    Ok(())
}

/// ロック取得後の確定境界（非TX操作用）で同じ管理者セッションの有効性を再確認する
#[allow(clippy::result_large_err)]
pub(super) async fn verify_admin_write_session(
    state: &AppState,
    session: &AdminSessionGuard,
) -> Result<(), Response> {
    verify_admin_write_session_status(state, session)
        .await
        .map_err(AdminWriteAuthError::into_response)
}

mod auth;
mod config;
mod entities;
mod ops;

pub use auth::*;
pub use config::*;
pub use entities::*;
pub use ops::*;

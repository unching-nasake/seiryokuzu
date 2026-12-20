use super::*;

#[derive(Clone, Copy)]
pub(super) enum SessionOwner {
    Registration(i64, u64),
    User(i64),
    Impersonation(i64),
    Admin,
}

/// 旧セッションの削除と新規発行を同じTXで確定し、コミット後だけキャッシュを入れ替える。
pub(super) async fn rotate_session(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
    owner: SessionOwner,
    old_token: Option<String>,
) -> Result<(String, String), Response> {
    let admin = matches!(owner, SessionOwner::Admin);
    let old_hash = old_token.map(|token| hash_session_token(&token));
    let mut deleted = false;
    if let Some(hash) = &old_hash {
        let sql = if admin {
            "DELETE FROM admin_sessions WHERE token = ?"
        } else {
            // 明示的な交替だけで解除する。セッション削除後は外部キーにより所有情報が消える。
            sqlx::query("DELETE FROM push_subscriptions WHERE session_token = ?")
                .bind(hash).execute(&mut *tx).await
                .map_err(|e| api_internal_err("旧セッションのPush購読削除失敗", e))?;
            "DELETE FROM sessions WHERE token = ?"
        };
        deleted = sqlx::query(sql)
            .bind(hash)
            .execute(&mut *tx)
            .await
            .map_err(|e| api_internal_err("旧セッション削除失敗", e))?
            .rows_affected() > 0;
    }

    let token = generate_session_token();
    let hash = hash_session_token(&token);
    let issued = Utc::now();
    let now = issued.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let ttl = if admin { ADMIN_SESSION_TTL_SECS } else { USER_SESSION_TTL_SECS };
    let expiry = issued + chrono::Duration::seconds(ttl);
    let expires = expiry.timestamp();
    let mut evicted = match owner {
        SessionOwner::Admin => {
            sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)")
                .bind(&hash).bind(&state.config.admin_id).bind(&now).bind(expires)
                .execute(&mut *tx).await.map_err(|e| api_internal_err("管理者セッション登録失敗", e))?;
            crate::db::enforce_admin_session_limit_in_tx(&mut tx, &state.config.admin_id, 5).await
        }
        SessionOwner::Registration(uid, _) | SessionOwner::User(uid) | SessionOwner::Impersonation(uid) => {
            sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)")
                .bind(&hash).bind(uid).bind(&now).bind(expires)
                .execute(&mut *tx).await.map_err(|e| {
                    if matches!(owner, SessionOwner::User(_)) && e.to_string().contains("FOREIGN KEY") {
                        api_err(StatusCode::UNAUTHORIZED, "ユーザー名またはパスワードが正しくありません")
                    } else {
                        api_internal_err("セッション登録失敗", e)
                    }
                })?;
            if matches!(owner, SessionOwner::Registration(..)) {
                Ok(Vec::new())
            } else {
                crate::db::enforce_user_session_limit_in_tx(&mut tx, uid, 10).await
            }
        }
    }.map_err(|e| api_internal_err("セッション上限整理失敗", e))?;

    if let Some(old) = old_hash {
        if deleted {
            evicted.push(old);
        } else if admin {
            state.invalidate_admin_session_if_present(&old);
        } else {
            state.invalidate_user_session_if_present(&old);
        }
    }
    let epoch = match owner {
        SessionOwner::Admin => state.current_admin_session_cache_epoch(),
        SessionOwner::Registration(_, initial) if evicted.is_empty() => initial,
        _ => state.current_session_cache_epoch(),
    };
    tx.commit().await.map_err(|e| api_internal_err("セッション発行TXコミット失敗", e))?;
    match owner {
        SessionOwner::Admin => state.replace_admin_session_cache(
            &evicted, hash, state.config.admin_id.clone(), expires, epoch,
        ),
        SessionOwner::Registration(uid, _) | SessionOwner::User(uid) | SessionOwner::Impersonation(uid) => {
            state.replace_user_session_cache(&evicted, hash, uid, expires, epoch);
        }
    }
    let cookie = if admin {
        build_session_cookie(
            "seiryokuzu_admin_session", &token, ADMIN_SESSION_TTL_SECS, "Strict",
            state.config.cookie_secure,
        )
    } else {
        // 応答の到着時刻に依存せず、DB と同じ秒に失効させる。
        let secure = if state.config.cookie_secure { "; Secure" } else { "" };
        format!(
            "seiryokuzu_session={token}; HttpOnly; SameSite=Lax; Path=/; Expires={}{}",
            expiry.format("%a, %d %b %Y %H:%M:%S GMT"), secure,
        )
    };
    Ok((token, cookie))
}

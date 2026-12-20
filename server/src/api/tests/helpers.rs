use super::super::*;
use crate::config::Config;
use std::path::PathBuf;

pub(super) fn test_config() -> Config {
    Config {
        bind_addr: "127.0.0.1:0".into(),
        db_path: PathBuf::from(":memory:"),
        static_dir: PathBuf::from("."),
        dev_mode: true,
        map_seed: Some(1),
        admin_id: "admin".into(),
        admin_password: Some("admin".into()),
        trust_proxy: false,
        trusted_proxies: crate::config::default_loopback_proxies(),
        proxy_ip_header: crate::config::ProxyIpHeader::Auto,
        proxy_trusted_hops: 1,
        cookie_secure: false,
        allowed_origins: Vec::new(),
        db_synchronous_full: false,
        backup_dir: PathBuf::from("data/backups"),
        backup_instance_id: None,
        backup_interval_hours: 0,
        backup_keep_count: 7,
        max_users_per_season: 2000,
        register_daily_limit_per_ip: 10,
        invite_code: None,
        turnstile_site_key: None,
        turnstile_secret_key: None,
        metrics_token: None,
        vapid_public_key: None,
        vapid_private_key: None,
        vapid_subject: None,
        push_allowed_hosts: Vec::new(),
        rayon_threads: None,
    }
}

pub(super) async fn insert_test_user(pool: &sqlx::SqlitePool, username: &str, token: &str) -> i64 {
    let now = Utc::now().to_rfc3339();
    let expires = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();
    let res = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'h', 50, 0, ?)",
    )
    .bind(username)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    let uid = res.last_insert_rowid();
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, unixepoch(?), ?)")
        .bind(hash_session_token(token))
        .bind(uid)
        .bind(&expires)
        .bind(&now)
        .execute(pool)
        .await
        .unwrap();
    uid
}

pub(super) fn auth_headers(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {}", token)).unwrap(),
    );
    h
}

pub(super) fn logout_headers(token: &str) -> HeaderMap {
    let mut headers = auth_headers(token);
    let id = hash_session_token(&format!("logout:{token}"));
    headers.insert("x-logout-id", HeaderValue::from_str(&id).unwrap());
    headers
}

pub(super) async fn member_joined_gen(
    pool: &sqlx::SqlitePool,
    faction_id: i64,
    user_id: i64,
) -> i64 {
    sqlx::query_scalar(
        "SELECT joined_gen FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) async fn kick_payload(
    pool: &sqlx::SqlitePool,
    faction_id: i64,
    user_id: i64,
) -> Json<crate::api::factions::KickPayload> {
    let expected_joined_gen = sqlx::query_scalar::<_, i64>(
        "SELECT joined_gen FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .unwrap()
    .unwrap_or(1);
    Json(crate::api::factions::KickPayload {
        user_id,
        expected_joined_gen: Some(expected_joined_gen),
    })
}

pub(super) async fn delete_faction_payload(
    state: &AppState,
    faction_id: i64,
) -> Option<Json<AdminDeleteFactionPayload>> {
    let entity_generation = state.current_entity_generation().await.unwrap();
    let expected_name: String = sqlx::query_scalar(
        "SELECT name FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(state.current_season_id())
    .fetch_optional(&state.pool)
    .await
    .unwrap()
    .unwrap_or_default();
    Some(Json(AdminDeleteFactionPayload {
        entity_generation,
        expected_name,
    }))
}

pub(super) async fn delete_user_payload(
    state: &AppState,
    user_id: i64,
) -> Option<Json<AdminDeleteUserPayload>> {
    let entity_generation = state.current_entity_generation().await.unwrap();
    let season_id = state.current_season_id();
    let (expected_username, user_faction_id): (String, i64) =
        sqlx::query_as("SELECT username, faction_id FROM users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap()
            .unwrap_or_default();
    let leader_fid: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM factions WHERE leader_user_id = ? AND season_id = ?",
    )
    .bind(user_id)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    let (expected_faction_id, expected_outcome) = if let Some(fid) = leader_fid {
        let other_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM faction_members WHERE faction_id = ? AND user_id != ?",
        )
        .bind(fid)
        .bind(user_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        (
            fid,
            if other_cnt > 0 {
                ExpectedUserDeleteOutcome::TransferLeader
            } else {
                ExpectedUserDeleteOutcome::DissolveFaction
            },
        )
    } else if user_faction_id > 0 {
        let exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM factions WHERE id = ? AND season_id = ?")
                .bind(user_faction_id)
                .bind(season_id)
                .fetch_optional(&state.pool)
                .await
                .unwrap();
        (
            if exists.is_some() { user_faction_id } else { 0 },
            ExpectedUserDeleteOutcome::UserOnly,
        )
    } else {
        (0, ExpectedUserDeleteOutcome::UserOnly)
    };
    Some(Json(AdminDeleteUserPayload {
        entity_generation,
        expected_username,
        expected_faction_id,
        expected_outcome,
    }))
}

pub(super) async fn merge_user_payload(
    state: &AppState,
    target_user_id: i64,
    source_user_id: i64,
) -> Json<AdminMergeUserPayload> {
    let entity_generation = state.current_entity_generation().await.unwrap();
    let expected_target_username: String =
        sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
            .bind(target_user_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap()
            .unwrap_or_default();
    let expected_source_username: String =
        sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
            .bind(source_user_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap()
            .unwrap_or_default();
    Json(AdminMergeUserPayload {
        target_user_id,
        source_user_id,
        entity_generation,
        expected_target_username,
        expected_source_username,
    })
}

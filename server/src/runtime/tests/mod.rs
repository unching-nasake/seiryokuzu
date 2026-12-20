use crate::config::Config;
use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use axum::Router;
use chrono::Utc;
use std::path::PathBuf;
use tower::Service;

mod backup;
mod lifecycle;
mod router;
mod startup;
mod tick_boundary;

pub(super) fn test_config_with_origins(allowed_origins: Vec<String>) -> Config {
    Config {
        bind_addr: "127.0.0.1:0".into(),
        db_path: PathBuf::from(":memory:"),
        static_dir: PathBuf::from("."),
        dev_mode: false,
        map_seed: Some(1),
        admin_id: "admin".into(),
        admin_password: Some("admin".into()),
        trust_proxy: false,
        trusted_proxies: crate::config::default_loopback_proxies(),
        proxy_ip_header: crate::config::ProxyIpHeader::Auto,
        proxy_trusted_hops: 1,
        cookie_secure: false,
        allowed_origins,
        db_synchronous_full: false,
        backup_dir: PathBuf::from("data/backups"),
        backup_interval_hours: 0,
        backup_instance_id: None,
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


pub(super) async fn call_router(router: &mut Router, req: Request<Body>) -> Response {
    futures_util::future::poll_fn(|cx| {
        <Router as Service<Request<Body>>>::poll_ready(router, cx)
    })
    .await
    .expect("ルーターが ready になりませんでした");
    <Router as Service<Request<Body>>>::call(router, req)
        .await
        .expect("ルーター呼び出しに失敗しました")
}


pub(super) fn temp_bootstrap_config(label: &str) -> (PathBuf, Config) {
    let unique = format!(
        "seiryokuzu_bootstrap_{}_{}_{}",
        label,
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    );
    let temp_dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&temp_dir).unwrap();
    let mut cfg = test_config_with_origins(Vec::new());
    cfg.db_path = temp_dir.join("seiryokuzu.db");
    cfg.backup_dir = temp_dir.join("backups");
    cfg.dev_mode = true;
    (temp_dir, cfg)
}

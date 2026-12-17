use super::super::Config;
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

pub(super) fn set_calendar(state: &crate::state::AppState, month: u32, day: u8) {
    let mut rules = state.game_rules.write();
    rules.season_origin_month = month;
    rules.season_start_day = day;
    rules.max_ticks = crate::season::SeasonSchedule::from_rules(*rules).max_ticks(1);
}

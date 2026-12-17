use super::super::action::{
    process_cell_action_batch_with_discount, ActionSessionContext, BatchEncirclementDiscountState,
    DeferredTerritoryLog,
};
use crate::config::Config;
use crate::protocol::ClientActionMsg;
use crate::state::AppState;
use std::path::PathBuf;

/// 既存テスト向けのバッチ実行ヘルパー（包囲割引なし経路の簡易呼び出し）
pub(super) async fn process_cell_action_batch_inner(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
    check_ip_limit: bool,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> (Vec<u8>, Option<DeferredTerritoryLog>) {
    let mut discount_state: Option<BatchEncirclementDiscountState> = None;
    process_cell_action_batch_with_discount(
        state,
        ip,
        uid,
        msg,
        check_ip_limit,
        0,
        &mut discount_state,
        session_ctx,
    )
    .await
}

/// テスト用のデフォルト Config を生成する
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
        allowed_origins: vec![],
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

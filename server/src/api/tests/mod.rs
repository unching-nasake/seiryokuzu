mod abandon;
mod admin_config_phase;
mod admin_ops;
mod auth;
mod auto_paint;
mod cession;
mod diplomacy;
mod factions;
mod helpers;

pub(super) fn isolated_config() -> crate::config::Config {
    helpers::test_config()
}
mod join_requests;
mod logs;
mod points;
mod public_notifications;
mod timelapse;

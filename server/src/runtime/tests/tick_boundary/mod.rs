use super::super::startup::*;
use super::super::tasks::*;
use super::temp_bootstrap_config;
use crate::db;
use crate::season::{self, SeasonPhase, SeasonSchedule};
use chrono::Utc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

mod custom_limit_and_grace;
mod natural_end_and_schedule;
mod regeneration_and_opening;
mod tracker_and_catchup;

async fn regeneration_state() -> crate::state::AppState {
    crate::state::AppState::new(
        super::test_config_with_origins(vec![]),
        db::init_memory_db().await.unwrap(),
        crate::board::Board::from_terrain(50, 50, &[1; 2500]),
        crate::map_gen::MapGenParams::default_with_seed(1),
        1,
    )
}

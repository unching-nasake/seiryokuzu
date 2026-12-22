use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod all_config_and_regen;
mod phase_and_schedule;
mod rules_and_ap_config;

async fn run_active_mode_switch(
    from_fixed: bool,
    switch_first: bool,
    max_ticks: u32,
) -> (u32, u32, SeasonPhase) {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 5;
        rules.max_ticks = max_ticks;
        rules.max_ticks_auto = Some(false);
    }
    let start = crate::season::cycle_start_utc(1, state.current_schedule());
    let first = start + chrono::Duration::minutes(5);
    let second = start + chrono::Duration::minutes(10);
    let now = second + chrono::Duration::seconds(1);
    *state.phase_override.write() = from_fixed.then_some(SeasonPhase::Active);
    let tick = state.execute_scheduled_tick(false, first.timestamp() / 60, None, first)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 1);
    if from_fixed {
        // 自動に戻すとき、手動で1回進めた分も残す。
        let manual = state.execute_manual_tick_with_clock(|| first + chrono::Duration::seconds(1))
            .await.unwrap();
        assert_eq!(manual.tick_number, 2);
    }
    let next = (!from_fixed).then_some(SeasonPhase::Active);
    if switch_first {
        apply_phase_override_change_at(&state, next, now).await.unwrap();
    }
    let run = || state.execute_scheduled_tick_for_slot(false, second.timestamp() / 60, None, second, now);
    let tick = run().await.unwrap().expect("切替と重なった定期枠も1回実行する");
    if !switch_first {
        apply_phase_override_change_at(&state, next, now).await.unwrap();
    }
    assert!(run().await.unwrap().is_none());
    assert_eq!(
        crate::db::load_setting(&state.pool, "manual_tick_offset").await,
        Some(state.manual_tick_offset.read().to_string()),
    );
    (tick.tick_number, state.tick_number_at(now), state.phase_at(now))
}

async fn setup_phase_admin() -> (Arc<AppState>, HeaderMap, SocketAddr) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_prep_auto".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_prep_auto"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    (state, adm_headers, addr)
}

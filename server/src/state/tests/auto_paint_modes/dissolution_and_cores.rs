use super::*;

#[tokio::test]
async fn auto_paint_all_dissolves_faction_immediately_when_last_core_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    // 勢力1の中核 (20, 20) と 勢力2の最後の中核 (21, 20) のみ隣接陸地
    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 10;
    board.cells[idx1].set_core(true);

    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);

    // 離れた海上に勢力2の通常領土 (50, 50) と 旧中核履歴空き地 (60, 60)
    let idx_rem = board.idx(50, 50);
    board.cells[idx_rem].terrain = 1;
    board.cells[idx_rem].faction_id = 2;
    board.cells[idx_rem].color_id = 10;
    board.cells[idx_rem].layers = 2;

    let idx_old = board.idx(60, 60);
    board.cells[idx_old].terrain = 1;
    board.cells[idx_old].old_core_faction = 2;
    board.cells[idx_old].set_old_core_ttl(5);

    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '自動防衛国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 滅亡後の離島の消去を観察できるよう、攻撃側の AP は最後の中核 1 マス分に限定する。
    // 防衛側は先に動いても AP=1 では相手の中核を奪えない。
    {
        let mut cost = state.cost_config.write();
        cost.claim_cost = 1;
        cost.enemy_core_multiplier = 2.0;
        cost.encirclement_attack_discount_pct = 0;
    }
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, created_at) VALUES (1, 'att_u', 'h', 2, 1, 1, 0, 'all', 'invade', ?), (2, 'def_u', 'h', 1, 2, 1, 0, 'all', 'invade', ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    let mut found_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "faction_extinct" && ev["faction_id"] == 2 {
                    assert_eq!(ev["faction_name"], "自動防衛国");
                    assert_eq!(ev["destroyed_by_faction_id"], 1);
                    assert_eq!(ev["destroyed_by_faction_name"], "自動攻撃国");
                    found_extinct = true;
                }
            }
        }
    }
    assert!(found_extinct);

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx2].faction_id, 1);
        assert_eq!(b.cells[idx2].old_core_faction, 0);
        assert_eq!(b.cells[idx_rem].faction_id, 0);
        assert_eq!(b.cells[idx_rem].layers, 0);
        assert_eq!(b.cells[idx_old].old_core_faction, 0);
        assert_eq!(b.cells[idx_old].old_core_ttl(), 0);
    }

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);

    let (def_fid, def_ap_en): (i64, i64) =
        sqlx::query_as("SELECT faction_id, auto_paint_enabled FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((def_fid, def_ap_en), (0, 0));

    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);
}

#[tokio::test]
async fn auto_paint_targeted_dissolves_faction_when_last_core_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx1 = board.idx(20, 20);
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 1;
    board.cells[idx1].set_core(true);

    let idx2 = board.idx(21, 20);
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;
    board.cells[idx2].set_core(true);

    let idx_rem = board.idx(55, 55);
    board.cells[idx_rem].faction_id = 2;
    board.cells[idx_rem].color_id = 10;
    board.cells[idx_rem].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 21, "y": 20 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '狙撃攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '狙撃防衛国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at) VALUES (1, 'att_tgt', 'h', 50, 1, 1, 0, 'targeted', ?, ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx2].faction_id, 1);
        assert_eq!(b.cells[idx2].old_core_faction, 0);
        assert_eq!(b.cells[idx_rem].faction_id, 0);
    }

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);
}

#[tokio::test]
async fn auto_paint_all_dissolves_faction_when_last_non_core_territory_captured() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

    let idx1 = board.idx(20, 20);
    board.cells[idx1].terrain = 1;
    board.cells[idx1].faction_id = 1;
    board.cells[idx1].color_id = 5;
    board.cells[idx1].layers = 10;
    board.cells[idx1].set_core(true);

    // 勢力2は非中核マス (21, 20) 1つのみ所有
    let idx2 = board.idx(21, 20);
    board.cells[idx2].terrain = 1;
    board.cells[idx2].faction_id = 2;
    board.cells[idx2].color_id = 10;
    board.cells[idx2].layers = 1;

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '非中核小国', 10, 2, 100, 1, 0, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, created_at) VALUES (1, 'att_u', 'h', 50, 1, 1, 0, 'all', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(summary.newly_extinct_factions, vec![2]);

    let mut found_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "faction_extinct" && ev["faction_id"] == 2 {
                    assert_eq!(ev["reason"], "no_territory");
                    assert_eq!(ev["destroyed_by_faction_id"], 1);
                    found_extinct = true;
                }
            }
        }
    }
    assert!(found_extinct);

    let f2_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f2_cnt, 0);
}

#[tokio::test]
async fn auto_paint_targeted_only_cores_core_adjacent_neutral_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // y=9 を海にして (10,10) 港と沿岸飛び地 (12,10) を同一海域で結ぶ
    for x in 0..100 {
        let sea_idx = board.idx(x, 9);
        board.cells[sea_idx].terrain = 0;
    }

    // 本拠地中核 (10, 10)
    let idx_home = board.idx(10, 10);
    board.cells[idx_home].faction_id = 1;
    board.cells[idx_home].color_id = 4;
    board.cells[idx_home].layers = 1;
    board.cells[idx_home].set_core(true);

    // 戦争相手の非中核マス (10, 11) と維持用中核 (50, 50)
    let idx_enemy = board.idx(10, 11);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].color_id = 10;
    board.cells[idx_enemy].layers = 1;
    let idx_f2_core = board.idx(50, 50);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 10;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    state.game_rules.write().initial_core_quota = 5;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 10, 2, 1, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 飛び地マス (12, 10) のみを指定して自動塗り → 飛び地のため初期中核枠を消費せず非中核になる
    let enclave_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 12, "y": 10 }]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at) VALUES (1, 'ap_enc', 'h', 50, 1, 1, 0, 'targeted', 1, ?, ?)",
    )
    .bind(&enclave_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        let c_enc = b.cells[b.idx(12, 10)];
        assert_eq!(c_enc.faction_id, 1);
        assert!(
            !c_enc.is_core(),
            "自動塗りで獲得した飛び地マスは初期中核枠が残っていても非中核になるべきです"
        );
    }
    let used_mid: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_mid, 1);

    // 2. 本拠地と飛び地を繋ぐ (11, 10) を指定して自動塗り → (11, 10) が即中核化し、連結した飛び地 (12, 10) も残枠内で昇格する
    let bridge_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 11, "y": 10 }]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&bridge_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert!(b.cells[b.idx(11, 10)].is_core());
        assert!(
            b.cells[b.idx(12, 10)].is_core(),
            "本拠地と連結した既存の飛び地マスも初期中核枠内で昇格するべきです"
        );
    }
    let used_after_bridge: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_after_bridge, 3);

    // 3. 中核隣接の敵通常マス (10, 11) 奪取と、その非中核マス (10, 11) のみに隣接する空き地 (10, 12) はどちらも非中核かつ枠消費なし
    let extra_targets = serde_json::json!({
        "rects": [],
        "cells": [{ "x": 10, "y": 11 }, { "x": 10, "y": 12 }]
    })
    .to_string();
    sqlx::query("UPDATE users SET auto_paint_targets = ? WHERE id = 1")
        .bind(&extra_targets)
        .execute(&state.pool)
        .await
        .unwrap();

    state.run_auto_paint_tick(1).await.unwrap();
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 11)].faction_id, 1);
        assert!(
            !b.cells[b.idx(10, 11)].is_core(),
            "中核に隣接する敵通常マス奪取は初期中核にならないべきです"
        );
        assert_eq!(b.cells[b.idx(10, 12)].faction_id, 1);
        assert!(
            !b.cells[b.idx(10, 12)].is_core(),
            "非中核のみに隣接する空き地は初期中核にならないべきです"
        );
    }
    let used_final: i64 =
        sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(used_final, 3);
}

#[tokio::test]
async fn auto_paint_extinction_resets_remote_encirclement() {
    use crate::board::ActionMode;
    use crate::protocol::{ClientActionMsg, STATUS_OK};
    for manual in [false, true] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);

        // 勢力1の中核 (20, 20) と 勢力2の最後の中核 (21, 20) のみ隣接陸地
        let idx1 = board.idx(20, 20);
        board.cells[idx1].terrain = 1;
        board.cells[idx1].faction_id = 1;
        board.cells[idx1].color_id = 5;
        board.cells[idx1].layers = 10;
        board.cells[idx1].set_core(true);

        let idx2 = board.idx(21, 20);
        board.cells[idx2].terrain = 1;
        board.cells[idx2].faction_id = 2;
        board.cells[idx2].color_id = 10;
        board.cells[idx2].layers = 1;
        board.cells[idx2].set_core(true);

        // 離れた海上に勢力2の通常領土 (50, 50) と 旧中核履歴空き地 (60, 60)
        let idx_rem = board.idx(50, 50);
        board.cells[idx_rem].terrain = 1;
        board.cells[idx_rem].faction_id = 2;
        board.cells[idx_rem].color_id = 10;
        board.cells[idx_rem].layers = 2;

        let idx_old = board.idx(60, 60);
        board.cells[idx_old].terrain = 1;
        board.cells[idx_old].old_core_faction = 2;
        board.cells[idx_old].set_old_core_ttl(5);

        let center = board.idx(51, 50);
        let control = board.idx(70, 70);
        for (x, y) in [(51, 50), (70, 70)] {
            for ny in y - 1..=y + 1 {
                for nx in x - 1..=x + 1 {
                    let idx = board.idx(nx, ny);
                    if idx == idx_rem {
                        continue;
                    }
                    let cell = &mut board.cells[idx];
                    cell.terrain = 1;
                    cell.faction_id = if nx == x && ny == y { 3 } else { 4 };
                    cell.color_id = cell.faction_id as u8;
                    cell.layers = 1;
                    cell.set_core(cell.faction_id == 4);
                }
            }
            let idx = board.idx(x, y);
            board.cell_encirclement.insert(
                idx,
                crate::board::CellEncirclement {
                    owner_faction_id: 3,
                    ticks: if idx == center { 8 } else { 4 },
                },
            );
        }
        let remote = board.idx(90, 90);
        board.cells[remote].terrain = 1;
        board.cells[remote].faction_id = 3;
        board.cells[remote].layers = 1;
        board.cells[remote].set_core(true);
        let state = AppState::new(test_config(), pool, board, params, 1);
        {
            let mut ap = state.ap_config.write();
            ap.refill_min = 0;
            ap.refill_max = 0;
        }
        *state.phase_override.write() = Some(SeasonPhase::Active);

        let now = Utc::now().to_rfc3339();
        sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, allow_auto_paint, ever_had_territory, created_at) VALUES (1, 1, '自動攻撃国', 5, 1, 100, 1, 1, 1, 1, ?), (2, 1, '自動防衛国', 10, 2, 100, 2, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
        // 滅亡後の離島の消去を観察できるよう、攻撃側の AP は最後の中核 1 マス分に限定する。
        // 防衛側は先に動いても AP=1 では相手の中核を奪えない。
        {
            let mut cost = state.cost_config.write();
            cost.claim_cost = 1;
            cost.enemy_core_multiplier = 2.0;
            cost.encirclement_attack_discount_pct = 0;
        }
        sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, created_at) VALUES (1, 'att_u', 'h', 2, 1, 1, 0, 'all', 'invade', ?), (2, 'def_u', 'h', 1, 2, 1, 0, 'all', 'invade', ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        state.game_rules.write().supply_cut_abandon_ticks = 0;
        state.game_rules.write().encirclement_capture_ticks = 10;
        for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,initial_core_used,territory_count,core_count,ever_had_territory,created_at) VALUES(3,1,'C',3,3,100,3,1,1,'2026'),(4,1,'D',4,4,100,15,15,1,'2026')",
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'BD',1)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,4)",
        "INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,5051,3,8),(1,7070,3,4)",
        "UPDATE users SET auto_paint_enabled=0 WHERE id=2",
        "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(3,'C','h',10,3,'2026'),(4,'D','h',10,4,'2026')",
        "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(3,3,'2026'),(4,4,'2026')",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, 1, 3, 2, &now)
                .await
                .unwrap();
        }
        let paint = |fid: u16, x, y| {
            crate::ws::process_cell_action_for_user(
                &state,
                "127.0.0.1",
                i64::from(fid),
                ClientActionMsg {
                    x,
                    y,
                    mode: ActionMode::Paint,
                    color_id: if fid == 1 { 5 } else { 4 },
                    confirm_war: None,
                    expected_faction_id: Some(fid),
                    condition: None,
                },
            )
        };
        if manual {
            sqlx::query("UPDATE users SET auto_paint_enabled=0")
                .execute(&state.pool)
                .await
                .unwrap();
            state.execute_hourly_tick(true).await.unwrap();
            assert_eq!(state.board.read().cell_encirclement[&center].ticks, 9);
            let reply = paint(1, 21, 20).await;
            assert_eq!(reply[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&reply));
        } else {
            let summary = state.execute_hourly_tick(true).await.unwrap();
            assert_eq!(summary.newly_extinct_factions, vec![2]);
        }

        {
            let b = state.board.read();
            assert_eq!(b.cells[idx_rem].faction_id, 0);
            assert!(!b.cell_encirclement.contains_key(&center));
            assert_eq!(b.cell_encirclement[&control].ticks, 5);
        }
        let rows: Vec<(i64, i64)> =
            sqlx::query_as("SELECT cell_idx,ticks FROM cell_encirclement WHERE owner_faction_id=3")
                .fetch_all(&state.pool)
                .await
                .unwrap();
        assert_eq!(rows, vec![(control as i64, 5)]);
        let reply = paint(4, 50, 50).await;
        assert_eq!(reply[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&reply));
        state.execute_hourly_tick(true).await.unwrap();
        let b = state.board.read();
        assert_eq!(b.cells[center].faction_id, 3);
        assert_eq!(b.cell_encirclement[&center].ticks, 1);
    }
}

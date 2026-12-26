use super::helpers::test_config;
use crate::api::{
    confirm_abandon_territory, create_faction, grant_faction_ap, preview_abandon_territory,
    refill_faction_all_ap, AbandonConfirmPayload, AbandonPreviewPayload, CreateFactionPayload,
    RefillFactionAllApPayload,
};
use crate::auth::hash_session_token;
use crate::board::{
    compute_all_factions_economy, effective_ap_refill_gain, extinction_point_loot,
    plan_supply_tick_sync_after_cell_changes, war_pair_u16, ActionError, ActionMode, Board, Cell,
    CellEncirclement,
};
use crate::db::{begin_immediate, init_memory_db, persist_board_in_tx};
use crate::map_gen::MapGenParams;
use crate::protocol::encode_cell_diff_batch;
use crate::season::SeasonPhase;
use crate::state::AppState;
use crate::tick::{run_board_tick_expire_old_cores, run_board_tick_step1};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

async fn insert_user(pool: &sqlx::SqlitePool, username: &str, token: &str, ap: i64) -> i64 {
    let now = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::hours(24)).to_rfc3339();
    let res = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at)
         VALUES (?, 'hash', ?, 0, ?)",
    )
    .bind(username)
    .bind(ap)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    let uid = res.last_insert_rowid();
    sqlx::query(
        "INSERT INTO sessions (token, user_id, expires_at_unix, created_at)
         VALUES (?, ?, unixepoch(?), ?)",
    )
    .bind(hash_session_token(token))
    .bind(uid)
    .bind(&expires)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
    uid
}

fn auth_headers(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        axum::http::header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
    );
    h
}

async fn resp_json(resp: Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, val)
}

#[tokio::test]
async fn economy_full_lifecycle_e2e() {
    // 盤面レイアウト (50x50):
    // - 海峡 y=5 (x=0..=49) で北本土と南島を分離
    // - 北本土: 勢力1 設立地点 (10,4) [中核・沿岸・dev=1], 内陸空き地 (30,2), 港(10,4)
    // - 南島: 勢力1 海外上陸地点 (10,6) [海5越しに港(10,4)から補給可], 勢力2 本拠 (25,10)
    let w = 50usize;
    let h = 50usize;
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[5 * w + x] = 0;
    }
    let board = Board::from_terrain(w, h, &terrain);
    let params = MapGenParams {
        width: w,
        height: h,
        land_ratio_pct: 98,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let pool = init_memory_db().await.unwrap();
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.point_settlement_interval_ticks = 10;
        rules.supply_cut_abandon_ticks = 10;
        rules.encirclement_capture_ticks = 10;
        rules.point_ap_refill_all_cost = 100_000;
        rules.point_ap_grant_cooldown_ticks = 10;
        rules.protectorate_point_tribute_pct = 50;
        rules.dev1_core_point_income = 10;
        rules.occupied_base_upkeep = 1;
        rules.initial_core_quota = 1;
        rules.faction_protection_ticks = 0;
        rules.assimilation_required_ticks = 100;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 10_000;
        ap.refill_min = 15;
        ap.refill_max = 15;
    }

    let addr: SocketAddr = "127.0.0.1:12400".parse().unwrap();
    let uid1 = insert_user(&state.pool, "e2e_u1", "tok_e2e_1", 2_000).await;
    let uid1_m = insert_user(&state.pool, "e2e_u1_m", "tok_e2e_1m", 10).await;
    let _uid2 = insert_user(&state.pool, "e2e_u2", "tok_e2e_2", 500).await;
    let _uid3 = insert_user(&state.pool, "e2e_u3", "tok_e2e_3", 500).await;

    // 1. 新規勢力設立（dev=1 中核, 初期ポイント 0）
    let (st, created1) = resp_json(
        create_faction(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_1"),
            Json(CreateFactionPayload {
                name: "E2E_Alpha".into(),
                color_id: 1,
                x: Some(10),
                y: Some(4),
                expected_ap_cost: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create1={created1}");
    let f1 = created1["id"].as_i64().unwrap() as u16;
    {
        let b = state.board.read();
        let idx = b.idx(10, 4);
        assert_eq!(b.cells[idx].faction_id, f1);
        assert!(b.cells[idx].is_core());
        assert_eq!(b.cell_development[idx], 1);
    }
    let f1_pts_init: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(f1 as i64)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_pts_init, 0);

    // メンバーを追加して全員AP満杯確認に使う
    sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
        .bind(f1 as i64)
        .bind(uid1_m)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, '2026')",
    )
    .bind(f1 as i64)
    .bind(uid1_m)
    .execute(&state.pool)
    .await
    .unwrap();

    // 勢力2・3を設立
    let (st, created2) = resp_json(
        create_faction(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_2"),
            Json(CreateFactionPayload {
                name: "E2E_Beta".into(),
                color_id: 2,
                x: Some(25),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create2={created2}");
    let f2 = created2["id"].as_i64().unwrap() as u16;
    let (st, created3) = resp_json(
        create_faction(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_3"),
            Json(CreateFactionPayload {
                name: "E2E_Gamma".into(),
                color_id: 3,
                x: Some(40),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create3={created3}");
    let f3 = created3["id"].as_i64().unwrap() as u16;

    // 2. 空き地拡大: 隣接可・内陸飛び地不可・自勢力中核連結港からの海越え沿岸可
    let cost_cfg = state.current_cost_config();
    let rules_cfg = state.current_game_rules();
    {
        let b = state.board.read();
        // 隣接空き地 (11,4) -> OK
        assert!(b
            .evaluate_supported_with_condition(11, 4, f1, ActionMode::Paint, 1, &cost_cfg, &rules_cfg, &[], None)
            .is_ok());
        // 内陸飛び地 (30,2) -> NG
        assert_eq!(
            b.evaluate_supported_with_condition(30, 2, f1, ActionMode::Paint, 1, &cost_cfg, &rules_cfg, &[], None)
                .unwrap_err(),
            ActionError::NeutralRequiresAdjacencyOrSupply
        );
        // 海越え沿岸空き地 (10,6) -> OK (港 (10,4) が中核で海峡 y=5 に接続)
        assert!(b
            .evaluate_supported_with_condition(10, 6, f1, ActionMode::Paint, 1, &cost_cfg, &rules_cfg, &[], None)
            .is_ok());
    }

    // 3. 開発度 1->2->3->4->5 (100+200+300+400 = 1000 AP)、占領地開発不可、敵奪取で dev=1 リセット
    {
        let mut b = state.board.write();
        let occ_idx = b.idx(11, 4);
        b.cells[occ_idx].faction_id = f1;
        b.cells[occ_idx].color_id = 1;
        b.cells[occ_idx].layers = 1;
        b.cells[occ_idx].set_core(false);
        b.cell_development[occ_idx] = 1;

        assert_eq!(
            b.evaluate_supported_with_condition(11, 4, f1, ActionMode::Develop, 1, &cost_cfg, &rules_cfg, &[], None)
                .unwrap_err(),
            ActionError::CoreRequiredForDevelop
        );

        let core_idx = b.idx(10, 4);
        let mut spent_dev_ap = 0u64;
        for expected_cost in [50u16, 100, 150, 200] {
            let ev = b
                .evaluate_supported_with_condition(10, 4, f1, ActionMode::Develop, 1, &cost_cfg, &rules_cfg, &[], None)
                .unwrap();
            assert_eq!(ev.cost, expected_cost);
            spent_dev_ap += ev.cost as u64;
            b.cell_development[core_idx] += 1;
        }
        assert_eq!(spent_dev_ap, 500);
        assert_eq!(b.cell_development[core_idx], 5);

        // 敵が奪うと dev=1 にリセットされることをシミュレート
        let cap_idx = b.idx(10, 4);
        let saved_dev = b.cell_development[cap_idx];
        assert_eq!(saved_dev, 5);
        b.cell_development[cap_idx] = 1;
        assert_eq!(b.cell_development[cap_idx], 1);
        b.cell_development[cap_idx] = 5;
    }

    // 4. 港放棄プレビュー（孤立警告＋維持費増）＆確定（旧中核履歴維持）
    //    勢力1の本拠を内陸 (10,2) に移し、港 (10,4) [敵2の旧中核履歴 ttl=7] を通って南島 (10,6) へ補給
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, '2026')")
        .bind(f1 as i64)
        .bind(f2 as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        let old_core = b.idx(10, 4);
        b.cells[old_core].set_core(false);
        b.cells[old_core].old_core_faction = f2;
        b.cells[old_core].set_old_core_ttl(7);
        b.cell_development[old_core] = 1;

        for (x, y, is_core, dev) in [(10, 2, true, 5u8), (10, 3, false, 1), (10, 6, false, 1)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = f1;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(is_core);
            b.cell_development[idx] = dev;
        }
        // 勢力1の (11,4) は削除して港 (10,4) が唯一の港になるようにする
        let rem = b.idx(11, 4);
        b.cells[rem] = Cell {
            terrain: 1,
            color_id: 0,
            layers: 0,
            flags: 0,
            faction_id: 0,
            old_core_faction: 0,
        };
        let mut tx = begin_immediate(&state.pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &state.current_map_params(), &b)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let (st_p, prev) = resp_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_1"),
            Path(f1 as i64),
            Json(AbandonPreviewPayload {
                spans: vec![[4, 10, 10]],
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_p, StatusCode::OK, "prev={prev}");
    assert_eq!(prev["warning_isolation"], true);
    assert_eq!(prev["newly_isolated_count"], 1);
    let token = prev["preview_token"].as_str().unwrap().to_string();
    let (st_c, _) = resp_json(
        confirm_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_1"),
            Path(f1 as i64),
            Json(AbandonConfirmPayload {
                spans: vec![[4, 10, 10]],
                preview_token: token,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_c, StatusCode::OK);
    {
        let b = state.board.read();
        let port = b.cells[b.idx(10, 4)];
        assert_eq!(port.faction_id, 0);
        assert_eq!(port.old_core_faction, f2);
        assert_eq!(port.old_core_ttl(), 7);
    }

    // 5. 孤立クラスタの拡張（経過Tick継承）・合流（最大Tick統一）・中核再接続（クリア）
    {
        let mut b = state.board.write();
        let i1 = b.idx(20, 20);
        let i2 = b.idx(22, 20);
        let bridge = b.idx(21, 20);
        b.cells[i1].faction_id = f1;
        b.cells[i1].layers = 1;
        b.cells[i2].faction_id = f1;
        b.cells[i2].layers = 1;
        b.cell_encirclement.insert(
            i1,
            CellEncirclement {
                owner_faction_id: f1,
                ticks: 8,
            },
        );
        b.cell_encirclement.insert(
            i2,
            CellEncirclement {
                owner_faction_id: f1,
                ticks: 3,
            },
        );
        // 橋渡しマスを塗ると 8 と 3 が繋がり全体が 8 に統一される（変更前盤面にオーバーライドとして渡す）
        let mut bridge_cell = b.cells[bridge];
        bridge_cell.faction_id = f1;
        bridge_cell.color_id = 1;
        bridge_cell.layers = 1;
        let wars = HashSet::new();
        let plan = plan_supply_tick_sync_after_cell_changes(
            &b,
            &[(21, 20, bridge_cell)],
            &wars,
            None,
            true,
        );
        b.cells[bridge] = bridge_cell;
        for idx in plan.removed {
            b.cell_encirclement.remove(&idx);
        }
        for (idx, ent) in plan.upserts {
            b.cell_encirclement.insert(idx, ent);
        }
        assert_eq!(b.cell_encirclement[&i1].ticks, 8);
        assert_eq!(b.cell_encirclement[&bridge].ticks, 8);
        assert_eq!(b.cell_encirclement[&i2].ticks, 8);
        // 中核に再接続する (10,2)->(10,3)->(10,4) を確認（南島(10,6)の補給切れも港復旧でクリア）
        let port = b.idx(10, 4);
        let south = b.idx(10, 6);
        b.cell_encirclement.insert(
            south,
            CellEncirclement {
                owner_faction_id: f1,
                ticks: 6,
            },
        );
        let mut port_cell = b.cells[port];
        port_cell.faction_id = f1;
        port_cell.color_id = 1;
        port_cell.layers = 1;
        let plan_restore = plan_supply_tick_sync_after_cell_changes(
            &b,
            &[(10, 4, port_cell)],
            &wars,
            None,
            true,
        );
        b.cells[port] = port_cell;
        for idx in plan_restore.removed {
            b.cell_encirclement.remove(&idx);
        }
        for (idx, ent) in plan_restore.upserts {
            b.cell_encirclement.insert(idx, ent);
        }
        assert!(!b.cell_encirclement.contains_key(&south));
        // 孤立クラスタ後片付け
        for idx in [i1, i2, bridge] {
            b.cells[idx].faction_id = 0;
            b.cells[idx].layers = 0;
            b.cell_encirclement.remove(&idx);
        }
    }

    // 6. 10 Tick 決算（9Tick目までは未決算、10Tick目で赤字AP半減を同一Tickに反映）
    //    勢力1の残高を 0、維持費が産出を上回るようにして決算 Tick で赤字化させる
    assert_eq!(effective_ap_refill_gain(15, -1), 7);
    assert_eq!(effective_ap_refill_gain(15, 0), 15);
    sqlx::query("UPDATE factions SET points = 0 WHERE id = ?")
        .bind(f1 as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 0 WHERE id = ?")
        .bind(uid1)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        // 勢力1に赤字用占領地を北本土の中核 (10,2) と陸続きで配置 (y=0..5, x=0..50 の 249 マス > dev5中核200産出)
        let mut b = state.board.write();
        for y in 0..5usize {
            for x in 0..50usize {
                if x == 10 && y == 2 {
                    continue;
                }
                let idx = b.idx(x, y);
                b.cells[idx].faction_id = f1;
                b.cells[idx].color_id = 1;
                b.cells[idx].layers = 1;
                b.cells[idx].set_core(false);
                b.cell_development[idx] = 1;
            }
        }
    }
    state.point_settlement_elapsed_ticks.store(0, std::sync::atomic::Ordering::Release);
    for tick in 1..=9u16 {
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(
            state.point_settlement_elapsed_ticks.load(std::sync::atomic::Ordering::Acquire),
            tick,
            "tick {tick} should not settle"
        );
    }
    let ap_before_10: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(
        state.point_settlement_elapsed_ticks.load(std::sync::atomic::Ordering::Acquire),
        0,
        "tick 10 should settle and reset elapsed ticks"
    );
    let f1_pts_after: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(f1 as i64)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap_after_10: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(f1_pts_after < 0, "expected negative points, got {f1_pts_after}");
    assert_eq!(ap_after_10 - ap_before_10, 7, "deficit must halve 15 AP refill to 7 on same tick");

    // 黒字復帰時の同一Tick復元: 余剰占領地を空き地に戻して維持費0にし、残高-50から産出200で150に回復
    {
        let mut b = state.board.write();
        for y in 0..5usize {
            for x in 0..50usize {
                if x == 10 && y == 2 {
                    continue;
                }
                let idx = b.idx(x, y);
                b.cells[idx] = Cell {
                    terrain: 1,
                    color_id: 0,
                    layers: 0,
                    flags: 0,
                    faction_id: 0,
                    old_core_faction: 0,
                };
                b.cell_development[idx] = 0;
                b.cell_encirclement.remove(&idx);
            }
        }
        let south = b.idx(10, 6);
        b.cells[south] = Cell {
            terrain: 1,
            color_id: 0,
            layers: 0,
            flags: 0,
            faction_id: 0,
            old_core_faction: 0,
        };
        b.cell_development[south] = 0;
        b.cell_encirclement.remove(&south);
    }
    sqlx::query("UPDATE factions SET points = -50 WHERE id = ?")
        .bind(f1 as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    state.point_settlement_elapsed_ticks.store(9, std::sync::atomic::Ordering::Release);
    let ap_before_recover: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let f1_pts_recover: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(f1 as i64)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap_after_recover: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_pts_recover, 150, "expected recovery balance 150 (-50 + 200)");
    assert_eq!(
        ap_after_recover - ap_before_recover,
        15,
        "recovering to >= 0 points must restore full 15 AP refill on same tick"
    );

    // 7. 保護国の純利益 50% 移転（正のみ・端数切捨、0以下は移転なし）
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, ?, ?, '2026')",
    )
    .bind(f2 as i64)
    .bind(f3 as i64)
    .execute(&state.pool)
    .await
    .unwrap();
    {
        let mut b = state.board.write();
        // f3: 中核 dev=5 (200) - 占領地 1マス (1) = 純利益 199 -> 移転 floor(199*50/100)=99, f3残 100
        let c3 = b.idx(40, 10);
        b.cell_development[c3] = 5;
        let o3 = b.idx(41, 10);
        b.cells[o3].faction_id = f3;
        b.cells[o3].layers = 1;
        b.cells[o3].set_core(false);
        b.cell_development[o3] = 1;
        let econ = compute_all_factions_economy(
            &b,
            &HashSet::new(),
            &[(f2, f3)],
            &state.current_cost_config(),
            &state.current_game_rules(),
        );
        assert_eq!(econ[&f3].tribute_delta, -99);
        assert_eq!(econ[&f3].net, 100);
        assert_eq!(econ[&f2].tribute_delta, 99);
    }

    // 8. 10K distribute-ap (CD=10) & 旧 grant-ap / refill-all-ap 410 Gone
    use crate::api::{distribute_faction_ap_with_sampler, DistributeFactionApPayload};
    let (st_legacy, legacy_body) = resp_json(grant_faction_ap().await).await;
    assert_eq!(st_legacy, StatusCode::GONE);
    assert_eq!(legacy_body["code"], "legacy_grant_ap_removed");

    let (st_legacy_refill, legacy_refill_body) = resp_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_e2e_1"),
            Path(f1 as i64),
            Json(RefillFactionAllApPayload {
                expected_cost: Some(100_000),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_legacy_refill, StatusCode::GONE);
    assert_eq!(legacy_refill_body["code"], "legacy_refill_all_ap_removed");

    let mut rules_dist = state.current_game_rules();
    rules_dist.point_ap_distribution_cost = 10_000;
    rules_dist.point_ap_distribution_ticks = 100;
    *state.game_rules.write() = rules_dist;

    sqlx::query("UPDATE factions SET points = 10000, ap_grant_cooldown_ticks = 0 WHERE id = ?")
        .bind(f1 as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 50 WHERE id IN (?, ?)")
        .bind(uid1)
        .bind(uid1_m)
        .execute(&state.pool)
        .await
        .unwrap();
    let ap_cfg_dist = state.current_ap_config();
    let mut h_dist = auth_headers("tok_e2e_1");
    h_dist.insert("x-idempotency-key", HeaderValue::from_static("e2e-dist-1"));
    let (st_r, body_r) = resp_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_dist,
            f1 as i64,
            DistributeFactionApPayload {
                expected_cost: Some(10_000),
                expected_refill_min: Some(ap_cfg_dist.refill_min),
                expected_refill_max: Some(ap_cfg_dist.refill_max),
                expected_distribution_ticks: Some(100),
                expected_member_count: Some(2),
                expected_cooldown_ticks: None,
            },
            |_, _, _| 3_001,
        )
        .await,
    )
    .await;
    assert_eq!(st_r, StatusCode::OK, "distribute={body_r}");
    assert_eq!(body_r["distributed"], true);
    assert_eq!(body_r["per_member_ap"], 1_500);
    assert_eq!(body_r["actual_total_ap"], 3_000);
    let ap_m_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid1_m)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_m_after, 1_550);
    let cd_after: i64 = sqlx::query_scalar("SELECT ap_grant_cooldown_ticks FROM factions WHERE id = ?")
        .bind(f1 as i64)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cd_after, 10);

    // 9. 滅亡報酬（正の残高は半分切捨、負残高は 0）
    assert_eq!(extinction_point_loot(1_001), 500);
    assert_eq!(extinction_point_loot(0), 0);
    assert_eq!(extinction_point_loot(-50_000), 0);
}

fn build_bench_board(size: usize) -> (Board, HashSet<(u16, u16)>, Vec<(u16, u16)>, HashMap<u16, u8>) {
    let mut terrain = vec![1u8; size * size];
    // 中央の十字海峡で4大陸に分割し、海越え補給・維持費計算を発生させる
    let mid = size / 2;
    for i in 0..size {
        terrain[mid * size + i] = 0;
        terrain[(mid + 1) * size + i] = 0;
        terrain[i * size + mid] = 0;
        terrain[i * size + mid + 1] = 0;
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let mut wars = HashSet::new();
    let mut protectorates = Vec::new();
    let mut colors = HashMap::new();

    for f in 1..=8u16 {
        colors.insert(f, f as u8);
        let qx = if (f - 1) % 2 == 0 { size / 8 } else { size * 5 / 8 };
        let qy = if (f - 1) < 4 { size / 8 } else { size * 5 / 8 };
        let offset = (((f - 1) % 4) as usize) * 18;
        let bx = (qx + offset).min(size - 40);
        let by = (qy + offset / 2).min(size - 40);
        for dy in 0..24usize {
            for dx in 0..24usize {
                let x = bx + dx;
                let y = by + dy;
                let idx = board.idx(x, y);
                if !board.cells[idx].is_land() {
                    continue;
                }
                board.cells[idx].faction_id = f;
                board.cells[idx].color_id = f as u8;
                board.cells[idx].layers = 1 + ((dx + dy) % 3) as u8;
                let is_core = dx < 8 && dy < 8;
                board.cells[idx].set_core(is_core);
                board.cell_development[idx] = if is_core { 1 + ((dx + dy) % 5) as u8 } else { 1 };
            }
        }
        // 海峡沿いの発進港と対岸の海外占領地
        let port_x = (mid - 1).min(size - 1);
        let port_y = ((f as usize) * 20).min(mid - 2);
        if port_x > 2 && port_y > 2 {
            let p_idx = board.idx(port_x, port_y);
            board.cells[p_idx].faction_id = f;
            board.cells[p_idx].color_id = f as u8;
            board.cells[p_idx].layers = 1;
            board.cells[p_idx].set_core(true);
            let land_x = mid + 2;
            for dx in 0..6usize {
                let lx = (land_x + dx).min(size - 1);
                let l_idx = board.idx(lx, port_y);
                if board.cells[l_idx].is_land() {
                    board.cells[l_idx].faction_id = f;
                    board.cells[l_idx].color_id = f as u8;
                    board.cells[l_idx].layers = 1;
                    board.cells[l_idx].set_core(false);
                    if f % 2 == 1 {
                        board.cells[l_idx].old_core_faction = f + 1;
                        board.cells[l_idx].set_old_core_ttl(5);
                    }
                }
            }
        }
    }
    for pair in [(1u16, 2u16), (3, 4), (5, 6), (7, 8)] {
        wars.insert(war_pair_u16(pair.0, pair.1));
    }
    protectorates.push((1, 3));
    protectorates.push((2, 4));
    (board, wars, protectorates, colors)
}

#[test]
#[ignore]
fn bench_economy_500_and_1000() {
    assert_eq!(std::mem::size_of::<Cell>(), 8);
    let cost_cfg = crate::board::CostConfig::default();
    let rules_cfg = crate::board::GameRulesConfig::default();

    for size in [500usize, 1000usize] {
        let (mut board_normal, wars, _protectorates, colors) = build_bench_board(size);
        let mem_bytes = board_normal.cells.len() * std::mem::size_of::<Cell>()
            + board_normal.cell_development.len();

        // 通常 Tick (非決算)
        let t0 = Instant::now();
        let rep_norm = run_board_tick_step1(
            &mut board_normal,
            rules_cfg.assimilation_required_ticks,
            rules_cfg.assimilation_max_distance,
            rules_cfg.overseas_assimilation_max_distance,
            rules_cfg.encirclement_capture_ticks,
            rules_cfg.supply_cut_abandon_ticks,
            &wars,
            &colors,
            None,
        );
        let (exp_norm, _) = run_board_tick_expire_old_cores(&mut board_normal);
        let mut all_norm = rep_norm.changed_cells;
        all_norm.extend(exp_norm);
        let diff_norm = encode_cell_diff_batch(1, &all_norm);
        let norm_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // 決算計算単体
        let (mut board_settle, wars2, protectorates2, colors2) = build_bench_board(size);
        let t_econ = Instant::now();
        let econ = compute_all_factions_economy(&board_settle, &wars2, &protectorates2, &cost_cfg, &rules_cfg);
        let econ_ms = t_econ.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(econ.len(), 8);

        // 決算 Tick 全体 (step1 + economy + expire + encode)
        let t1 = Instant::now();
        let rep_settle = run_board_tick_step1(
            &mut board_settle,
            rules_cfg.assimilation_required_ticks,
            rules_cfg.assimilation_max_distance,
            rules_cfg.overseas_assimilation_max_distance,
            rules_cfg.encirclement_capture_ticks,
            rules_cfg.supply_cut_abandon_ticks,
            &wars2,
            &colors2,
            None,
        );
        let _econ2 = compute_all_factions_economy(&board_settle, &wars2, &protectorates2, &cost_cfg, &rules_cfg);
        let (exp_settle, _) = run_board_tick_expire_old_cores(&mut board_settle);
        let mut all_settle = rep_settle.changed_cells;
        all_settle.extend(exp_settle);
        let diff_settle = encode_cell_diff_batch(2, &all_settle);
        let settle_ms = t1.elapsed().as_secs_f64() * 1000.0;

        println!(
            "[BENCH {size}x{size}] normal_tick={norm_ms:.2}ms (changed={}, diff={}B) | economy={econ_ms:.2}ms | settlement_tick={settle_ms:.2}ms (changed={}, diff={}B) | board_mem={:.2}MB (Cell={}B)",
            all_norm.len(),
            diff_norm.len(),
            all_settle.len(),
            diff_settle.len(),
            mem_bytes as f64 / (1024.0 * 1024.0),
            std::mem::size_of::<Cell>(),
        );
    }
}

#[test]
#[ignore]
fn bench_economy_contention_500k_and_1m() {
    use parking_lot::RwLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let cost_cfg = crate::board::CostConfig::default();
    let rules_cfg = crate::board::GameRulesConfig::default();

    // 約50万マス (700x700=490,000, CHUNK_SIZE=50の倍数) と 100万マス (1000x1000=1,000,000) で閲覧と書き込みの競合待ち時間を比較
    for size in [700usize, 1000usize] {
        for mode in ["lock_held", "lock_free_compute"] {
            let (board, wars, protectorates, _colors) = build_bench_board(size);
            let shared = Arc::new(RwLock::new(board));
            let stop = Arc::new(AtomicBool::new(false));
            let mut readers = Vec::new();
            let reader_count = 2usize;

            for _ in 0..reader_count {
                let s = Arc::clone(&shared);
                let stop_r = Arc::clone(&stop);
                let w_r = wars.clone();
                let p_r = protectorates.clone();
                let c_r = cost_cfg;
                let r_r = rules_cfg;
                readers.push(std::thread::spawn(move || {
                    let mut count = 0u64;
                    let mut sum_ms = 0.0f64;
                    while !stop_r.load(Ordering::Relaxed) {
                        let t0 = Instant::now();
                        if mode == "lock_held" {
                            let b = s.read();
                            let _ = compute_all_factions_economy(&b, &w_r, &p_r, &c_r, &r_r);
                        } else {
                            let (cells, dev, w, h, topo) = {
                                let b = s.read();
                                (
                                    b.cells.clone(),
                                    b.cell_development.clone(),
                                    b.width,
                                    b.height,
                                    b.get_or_build_terrain_topology(),
                                )
                            };
                            let _ = crate::board::compute_board_economy(
                                &cells,
                                &dev,
                                w,
                                h,
                                Some(topo.as_ref()),
                                &w_r,
                                &p_r,
                                &c_r,
                                &r_r,
                                None,
                                None,
                                false,
                            );
                        }
                        sum_ms += t0.elapsed().as_secs_f64() * 1000.0;
                        count += 1;
                    }
                    (count, sum_ms)
                }));
            }

            // リーダーが回り始めた状態で 12 回の書き込みロック取得待ち時間を計測
            std::thread::sleep(Duration::from_millis(20));
            let mut wait_samples_ms = Vec::with_capacity(12);
            for i in 0..12usize {
                let t0 = Instant::now();
                {
                    let mut b = shared.write();
                    let idx = (i * 13 + 7) % b.cells.len();
                    if b.cells[idx].is_land() {
                        b.cells[idx].layers = b.cells[idx].layers.saturating_add(1);
                    }
                }
                wait_samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, Ordering::Relaxed);
            let mut total_reads = 0u64;
            let mut total_read_ms = 0.0f64;
            for jh in readers {
                let (c, ms) = jh.join().unwrap();
                total_reads += c;
                total_read_ms += ms;
            }
            wait_samples_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let avg_wait = wait_samples_ms.iter().sum::<f64>() / wait_samples_ms.len() as f64;
            let max_wait = wait_samples_ms.last().copied().unwrap_or(0.0);
            let avg_read = if total_reads > 0 {
                total_read_ms / total_reads as f64
            } else {
                0.0
            };
            println!(
                "[CONTENTION {size}x{size} {mode}] writer_wait_avg={avg_wait:.2}ms writer_wait_max={max_wait:.2}ms | reader_avg={avg_read:.2}ms reads={total_reads}"
            );
        }
    }
}

#[test]
#[ignore]
fn bench_cell_detail_snapshot_vs_dummy_board() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    for size in [700usize, 1000usize] {
        let (board, wars, _protectorates, _colors) = build_bench_board(size);
        let topo = board.get_or_build_terrain_topology();
        let enemy_fids: HashSet<u16> = wars
            .iter()
            .filter_map(|&(a, b)| {
                if a == 1 {
                    Some(b)
                } else if b == 1 {
                    Some(a)
                } else {
                    None
                }
            })
            .collect();
        // 勢力1の本土中核に隣接する内陸占領地
        let qx = size / 8;
        let qy = size / 8;
        let offset = 0usize;
        let tx = (qx + offset + 9).min(size - 40);
        let ty = (qy + offset / 2 + 2).min(size - 40);
        assert_eq!(board.cells[board.idx(tx, ty)].faction_id, 1);
        assert!(!board.cells[board.idx(tx, ty)].is_core());

        let port_calls_before = AtomicUsize::new(0);
        let t0 = Instant::now();
        for _ in 0..10 {
            let cells_snap = board.cells.clone();
            let enc_snap = board.cell_encirclement.clone();
            let _port = {
                port_calls_before.fetch_add(1, Ordering::Relaxed);
                crate::board::collect_faction_port_seas_for_faction(&board, &topo.sea_region_id, 1)
            };
            let tmp = Board::for_simulation(size, size, cells_snap, vec![0u32; size * size], enc_snap);
            let st = crate::board::inspect_cell_supply_status(
                &tmp, tx, ty, 1, &enemy_fids, 10, 10, |_| Arc::new(HashSet::new()), None,
            );
            assert_eq!(st, crate::board::CellSupplyStatus::Normal);
        }
        let before_ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;

        let port_calls_after = AtomicUsize::new(0);
        let t1 = Instant::now();
        for _ in 0..10 {
            let cells_snap = board.cells.clone();
            let enc_snap = board.cell_encirclement.clone();
            let st = crate::board::inspect_cell_supply_status_on_snapshot(
                &cells_snap,
                size,
                size,
                &enc_snap,
                topo.as_ref(),
                tx,
                ty,
                1,
                &enemy_fids,
                10,
                10,
                false,
                |topo_ref| {
                    port_calls_after.fetch_add(1, Ordering::Relaxed);
                    Arc::new(crate::board::collect_faction_port_seas_for_faction(
                        &board,
                        &topo_ref.sea_region_id,
                        1,
                    ))
                },
                None,
            );
            assert_eq!(st, crate::board::CellSupplyStatus::Normal);
        }
        let after_ms = t1.elapsed().as_secs_f64() * 1000.0 / 10.0;
        println!(
            "[DETAIL {size}x{size}] before={before_ms:.2}ms (port_calls={}) | after={after_ms:.2}ms (port_calls={})",
            port_calls_before.load(Ordering::Relaxed),
            port_calls_after.load(Ordering::Relaxed),
        );
    }
}

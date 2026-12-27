use super::super::*;
use super::helpers::{insert_test_user, logout_headers, test_config};
use crate::board::{Board, CellEncirclement};
use crate::db::{begin_immediate, init_memory_db, persist_board_in_tx};
use crate::map_gen::MapGenParams;
use axum::http::StatusCode;

async fn response_json(resp: Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, val)
}

pub(super) async fn setup_abandon_state(board: Board) -> Arc<AppState> {
    setup_territory_state(board, init_memory_db().await.unwrap()).await
}

pub(super) async fn setup_territory_state(board: Board, pool: sqlx::SqlitePool) -> Arc<AppState> {
    let params = MapGenParams {
        width: board.width,
        height: board.height,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_leader = insert_test_user(&state.pool, "ab_leader", "tok_ab_l").await;
    let uid_vice = insert_test_user(&state.pool, "ab_vice", "tok_ab_v").await;
    let uid_member = insert_test_user(&state.pool, "ab_mem", "tok_ab_m").await;
    let uid_enemy = insert_test_user(&state.pool, "ab_enemy", "tok_ab_e").await;

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, points, created_at)
         VALUES (1, 1, 'Alpha', 1, ?, 10, 1, 0, 1, 0, '2026'),
                (2, 1, 'Enemy', 2, ?, 10, 1, 0, 1, 0, '2026')",
    )
    .bind(uid_leader)
    .bind(uid_enemy)
    .execute(&state.pool)
    .await
    .unwrap();

    for (fid, uid, vice) in [(1i64, uid_leader, 0i64), (1, uid_vice, 1), (1, uid_member, 0), (2, uid_enemy, 0)] {
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, ?, '2026')",
        )
        .bind(fid)
        .bind(uid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    state
}

#[tokio::test]
async fn abandon_validates_role_phase_skips_core_and_encircled_allows_supply_cut_and_preserves_old_core() {
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1: 中核 (10,10), 補給あり占領地 (11,10)[敵2の旧中核履歴ttl=6, dev=1]
    //        非包囲の補給切れ占領地 (30,30)[ticks=4], 完全包囲占領地 (20,20)
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);

    let occ = board.idx(11, 10);
    board.cells[occ].faction_id = 1;
    board.cells[occ].color_id = 1;
    board.cells[occ].layers = 3;
    board.cells[occ].old_core_faction = 2;
    board.cells[occ].set_old_core_ttl(6);
    board.set_development_in_place(11, 10, 1);

    let cut = board.idx(30, 30);
    board.cells[cut].faction_id = 1;
    board.cells[cut].color_id = 1;
    board.cells[cut].layers = 1;
    board.cell_encirclement.insert(cut, CellEncirclement { owner_faction_id: 1, ticks: 4 });

    for y in 19..=21usize {
        for x in 19..=21usize {
            if x != 20 || y != 20 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 2;
                board.cells[idx].color_id = 2;
                board.cells[idx].layers = 1;
            }
        }
    }
    let e_core = board.idx(19, 19);
    board.cells[e_core].set_core(true);
    let enc = board.idx(20, 20);
    board.cells[enc].faction_id = 1;
    board.cells[enc].color_id = 1;
    board.cells[enc].layers = 1;

    let state = setup_abandon_state(board).await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let spans = vec![[10u16, 10, 12], [20, 20, 20], [30, 30, 30]];

    // 一般メンバーは 403
    let (st, _) = response_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_m"),
            Path(1),
            Json(AbandonPreviewPayload { spans: spans.clone() }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 準備フェーズは拒否
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    let (st, _) = response_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_l"),
            Path(1),
            Json(AbandonPreviewPayload { spans: spans.clone() }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 副主でプレビュー: (11,10) と (30,30) が放棄可、(10,10)=中核, (20,20)=包囲, (12,10)=他(空き地)
    let (st, prev) = response_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_v"),
            Path(1),
            Json(AbandonPreviewPayload { spans: spans.clone() }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "prev={prev}");
    assert_eq!(prev["abandonable_count"], 2);
    assert_eq!(prev["skipped_core_count"], 1);
    assert_eq!(prev["skipped_encircled_count"], 1);
    assert_eq!(prev["skipped_other_count"], 1);
    assert!(prev["upkeep_delta"].as_i64().unwrap() < 0);
    let token = prev["preview_token"].as_str().unwrap().to_string();

    // 確認中に盤面変化があれば 409 abandon_preview_changed を返し盤面は変更しない
    {
        let mut b = state.board.write();
        let extra = b.idx(12, 10);
        b.cells[extra].faction_id = 1;
        b.cells[extra].color_id = 1;
        b.cells[extra].layers = 1;
    }
    let (st_c, body_c) = response_json(
        confirm_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_v"),
            Path(1),
            Json(AbandonConfirmPayload {
                spans: spans.clone(),
                preview_token: token,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_c, StatusCode::CONFLICT, "body_c={body_c}");
    assert_eq!(body_c["code"], "abandon_preview_changed");
    assert_eq!(state.board.read().cells[occ].faction_id, 1);

    // 最新トークンで確定実行 → (11,10),(12,10),(30,30) が空き地化し、旧中核履歴 (2, ttl=6) は維持される
    let fresh_token = body_c["preview"]["preview_token"].as_str().unwrap().to_string();
    let (st_ok, body_ok) = response_json(
        confirm_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_v"),
            Path(1),
            Json(AbandonConfirmPayload {
                spans,
                preview_token: fresh_token,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "body_ok={body_ok}");
    assert_eq!(body_ok["abandoned_count"], 3);

    {
        let b = state.board.read();
        assert_eq!(b.cells[c1].faction_id, 1);
        assert_eq!(b.cells[enc].faction_id, 1);
        assert_eq!(b.cells[occ].faction_id, 0);
        assert_eq!(b.cells[occ].layers, 0);
        assert_eq!(b.development_at(11, 10), 0);
        assert_eq!(b.cells[occ].old_core_faction, 2);
        assert_eq!(b.cells[occ].old_core_ttl(), 6);
        assert_eq!(b.cells[cut].faction_id, 0);
        assert!(!b.cell_encirclement.contains_key(&cut));
    }
}

#[tokio::test]
async fn abandon_port_warns_isolation_and_shows_increased_overseas_upkeep() {
    let mut terrain = vec![0u8; 50 * 50];
    // 本土 (1..=10, 4..=8)
    for y in 4..=8usize {
        for x in 1..=10usize {
            terrain[y * 50 + x] = 1;
        }
    }
    // 島 (20..=26, 4..=10)
    for y in 4..=10usize {
        for x in 20..=26usize {
            terrain[y * 50 + x] = 1;
        }
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    // 勢力1: 内陸中核 (2,6) から唯一の港 (10,6) 経由で島 (20,6) へ海上補給
    for x in 2..=10usize {
        let idx = board.idx(x, 6);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
    }
    let core = board.idx(2, 6);
    board.cells[core].set_core(true);
    let island = board.idx(20, 6);
    board.cells[island].faction_id = 1;
    board.cells[island].color_id = 1;
    board.cells[island].layers = 1;

    let unrelated = board.idx(25, 9);
    board.cells[unrelated].faction_id = 2;
    board.cells[unrelated].layers = 1;
    board.cell_encirclement.insert(unrelated, crate::board::CellEncirclement { owner_faction_id: 2, ticks: 2 });
    let state = setup_abandon_state(board).await;
    let mut events = state.broadcast_tx.subscribe();
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();
    let (st, prev) = response_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_l"),
            Path(1),
            Json(AbandonPreviewPayload {
                spans: vec![[6, 10, 10]],
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "prev={prev}");
    assert_eq!(prev["abandonable_count"], 1);
    assert_eq!(prev["warning_isolation"], true);
    assert_eq!(prev["newly_isolated_count"], 1);
    // 島 (20,6) は港喪失で直接距離 18 -> 維持費2 * 2倍 = 4 へ増加
    assert!(
        prev["after_upkeep"].as_i64().unwrap() > prev["current_upkeep"].as_i64().unwrap() - 1,
        "prev={prev}"
    );
    let token = prev["preview_token"].as_str().unwrap().to_string();

    // 放棄前に離島 (20,6) の詳細を取得し、発進港海域キャッシュが構築されていることを確認
    let (_, before_detail) = response_json(
        crate::api::get_board_cell(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            axum::extract::Query(crate::api::BoardCellQuery { x: 20, y: 6 }),
        )
        .await,
    )
    .await;
    assert_eq!(before_detail["supply_status"], "normal", "before={before_detail}");
    assert_eq!(before_detail["upkeep_no_own_port"], false, "before={before_detail}");
    assert!(
        state.faction_port_seas_cache.contains_key(&1),
        "port seas cache for faction 1 should be populated before abandon"
    );
    let port_ver_f1_before = state
        .faction_port_seas_versions
        .get(&1)
        .map(|v| *v)
        .unwrap_or(0);
    let port_ver_f2_before = state
        .faction_port_seas_versions
        .get(&2)
        .map(|v| *v)
        .unwrap_or(0);

    // 放棄前のスナップショットキャッシュを作成しておき、放棄後に失効・更新されることを検証する
    let epoch_before = state
        .snapshot_cache_epoch
        .load(std::sync::atomic::Ordering::Acquire);
    let ver_before = state
        .snapshot_version
        .load(std::sync::atomic::Ordering::Acquire);
    *state.snapshot_cache.write() = Some(crate::state::CachedSnapshot {
        version: ver_before,
        cache_epoch: epoch_before,
        map_generation: state
            .map_generation
            .load(std::sync::atomic::Ordering::Acquire),
        board_width: 50,
        board_height: 50,
        gz_bytes: axum::body::Bytes::from_static(b"stale"),
        cached_at: std::time::Instant::now(),
    });

    let (st_ok, _) = response_json(
        confirm_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_l"),
            Path(1),
            Json(AbandonConfirmPayload {
                spans: vec![[6, 10, 10]],
                preview_token: token,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);
    while let Ok(frame) = events.try_recv() {
        assert!(!String::from_utf8_lossy(&frame).contains("encirclement_changed"));
    }
    assert_eq!(state.board.read().cells[state.board.read().idx(10, 6)].faction_id, 0);
    assert!(
        state.snapshot_cache.read().is_none(),
        "abandon must invalidate snapshot_cache"
    );
    assert!(
        state
            .snapshot_cache_epoch
            .load(std::sync::atomic::Ordering::Acquire)
            > epoch_before,
        "abandon must bump snapshot_cache_epoch"
    );
    assert!(
        state
            .snapshot_version
            .load(std::sync::atomic::Ordering::Acquire)
            > ver_before,
        "abandon must bump snapshot_version"
    );
    let port_ver_f1_after = state
        .faction_port_seas_versions
        .get(&1)
        .map(|v| *v)
        .unwrap_or(0);
    let port_ver_f2_after = state
        .faction_port_seas_versions
        .get(&2)
        .map(|v| *v)
        .unwrap_or(0);
    assert!(
        port_ver_f1_after > port_ver_f1_before,
        "abandon must bump port seas version for abandoning faction"
    );
    assert_eq!(
        port_ver_f2_after, port_ver_f2_before,
        "abandon must not unnecessarily bump unrelated faction port seas version"
    );

    // 放棄後に離島 (20,6) の詳細を再取得すると補給切れ・自勢力港なしへ切り替わること
    let (st_after, after_detail) = response_json(
        crate::api::get_board_cell(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            HeaderMap::new(),
            axum::extract::Query(crate::api::BoardCellQuery { x: 20, y: 6 }),
        )
        .await,
    )
    .await;
    assert_eq!(st_after, StatusCode::OK, "after={after_detail}");
    assert_eq!(after_detail["supply_status"], "supply_cut", "after={after_detail}");
    assert_eq!(after_detail["upkeep_no_own_port"], true, "after={after_detail}");
}

#[tokio::test]
async fn abandon_persists_auto_cancelled_cession_notifications_in_db() {
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let core = board.idx(2, 2);
    board.cells[core].faction_id = 1;
    board.cells[core].color_id = 1;
    board.cells[core].layers = 1;
    board.cells[core].set_core(true);

    // 放棄対象かつ割譲提案対象の占領地 (3, 2)
    let occ = board.idx(3, 2);
    board.cells[occ].faction_id = 1;
    board.cells[occ].color_id = 1;
    board.cells[occ].layers = 1;

    let state = setup_abandon_state(board).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(4, "tok_ab_e".into(), tx);
    // 勢力1 -> 勢力2 へ (3, 2) の部分割譲提案を登録
    sqlx::query(
        "INSERT INTO cession_proposals (season_id, from_faction_id, to_faction_id, proposed_by, direction, mode, target_spans, cell_count, core_count, bbox_json, created_at)
         VALUES (1, 1, 2, 1, 'offer', 'partial', '[[2,3,3]]', 1, 0, '[3,2,3,2]', '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();
    let (st, prev) = response_json(
        preview_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_l"),
            Path(1),
            Json(AbandonPreviewPayload {
                spans: vec![[2, 3, 3]],
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "prev={prev}");
    let token = prev["preview_token"].as_str().unwrap().to_string();

    let (st_ok, body) = response_json(
        confirm_abandon_territory(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ab_l"),
            Path(1),
            Json(AbandonConfirmPayload {
                spans: vec![[2, 3, 3]],
                preview_token: token,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "body={body}");

    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0, "対象マスをすべて放棄した割譲提案は自動解消されるべき");

    for _ in 0..2 {
        for (token,expected) in [("tok_ab_l",1),("tok_ab_v",1),("tok_ab_m",0),("tok_ab_e",1)] {
            let (status, json) = response_json(list_notifications(
                ConnectInfo(addr), State(state.clone()), logout_headers(token),
                axum::extract::Query(ListNotificationsQuery { limit: None }),
            ).await).await;
            assert_eq!(status, StatusCode::OK);
            let count = json["items"].as_array().unwrap().iter()
                .filter(|n| n["title"] == "割譲提案自動解消").count();
            assert_eq!(count, expected);
        }
        let counts: Vec<(i64,i64)> = sqlx::query_as(
            "SELECT user_id,COUNT(*) FROM user_notifications WHERE season_id=1 AND kind='cession'
             AND title LIKE '%自動解消%' GROUP BY user_id ORDER BY user_id")
            .fetch_all(&state.pool).await.unwrap();
        // 両勢力の役職者のみ。一般メンバー(3)には永続通知しない。
        assert_eq!(counts, vec![(1,1),(2,1),(4,1)]);
    }
    let mut events = 0;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "cession_cancelled" && ev["auto_cancelled"] == true { events += 1; }
        }
    }
    assert_eq!(events, 1);
}

#[tokio::test]
async fn abandon_rechecks_progress_after_cell_stable_tick() {
    for supply_cut in [false, true] {
        let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
        let center = board.idx(20, 20);
        let own_home = board.idx(5, 5);
        for y in 19..=21 {
            for x in 19..=21 {
                let idx = board.idx(x, y);
                let fid = if idx == center { 2 } else { 1 };
                board.cells[idx].faction_id = fid;
                board.cells[idx].color_id = fid as u8;
                board.cells[idx].layers = 1;

            }
        }
        let isolated = board.idx(30, 30);
        let home = board.idx(10, 10);
        for (idx, fid) in [(isolated, 1), (home, 2), (own_home, 1)] {
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = fid as u8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(idx != isolated);
        }
        let state = setup_abandon_state(board).await;
        state.game_rules.write().supply_cut_abandon_ticks = if supply_cut { 10 } else { 0 };
        let addr = "127.0.0.1:12345".parse().unwrap();
        let spans = vec![[20, 19, 19], [30, 30, 30]];
        let (status, prev) = response_json(preview_abandon_territory(
            ConnectInfo(addr), State(state.clone()), logout_headers("tok_ab_l"), Path(1),
            Json(AbandonPreviewPayload { spans: spans.clone() }),
        ).await).await;
        assert_eq!(status, StatusCode::OK);
        let ready = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        *state.abandon_plan_hook.lock() = Some((ready.clone(), resume.clone()));
        let mut request = tokio::spawn(confirm_abandon_territory(
            ConnectInfo(addr), State(state.clone()), logout_headers("tok_ab_l"), Path(1),
            Json(AbandonConfirmPayload {
                spans, preview_token: prev["preview_token"].as_str().unwrap().to_owned(),
            }),
        ));
        tokio::select! {
            _ = ready.notified() => {},
            response = &mut request => panic!("放棄の事前計画前に終了 {:?}", response.unwrap().status()),
        }
        let version = state.snapshot_version.load(std::sync::atomic::Ordering::Acquire);
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(version, state.snapshot_version.load(std::sync::atomic::Ordering::Acquire));
        let target = if supply_cut { isolated } else { center };
        let query = "SELECT ticks FROM cell_encirclement WHERE season_id=1 AND cell_idx=?";
        assert_eq!(state.board.read().cell_encirclement[&target].ticks, 1);
        assert_eq!(sqlx::query_scalar::<_, i64>(query).bind(target as i64)
            .fetch_one(&state.pool).await.unwrap(), 1);
        resume.notify_one();
        let (status, body) = response_json(request.await.unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!state.board.read().cell_encirclement.contains_key(&target));
        assert_eq!(state.board.read().cells[isolated].faction_id, 0);
        assert_eq!(sqlx::query_scalar::<_, i64>(query).bind(target as i64)
            .fetch_optional(&state.pool).await.unwrap(), None);
    }
}

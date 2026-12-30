use super::*;

#[tokio::test]
async fn successive_declarations_share_only_the_first_suzerain_front() {
    let state = setup_alliance_paint().await;
    for sql in [
        "DELETE FROM alliance_members",
        "UPDATE factions SET territory_count=2, core_count=2 WHERE id IN (2,4)",
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
            VALUES(1,5,2,'2026'),(1,5,4,'2026')",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    {
        let mut b = state.board.write();
        for x in [11, 20] {
            let i = b.idx(x, 10);
            b.cells[i + 1] = b.cells[i];
            b.mark_chunk_dirty(x + 1, 10);
        }
    }
    let strike = |x, target, opponents: &[i64]| process_cell_action_for_user(
        &state, "127.0.0.1", 1, ClientActionMsg {
            x, y: 10, mode: ActionMode::Paint, color_id: 1, expected_faction_id: Some(1),
            confirm_war: Some(WarConfirm::new(target, 1, 100).with_scope(
                crate::db::wars::compute_war_scope_version(opponents, &[]))),
            condition: None,
        },
    );
    let first = strike(11, 2, &[2, 5]).await;
    assert_eq!(first[1], STATUS_OK);
    assert_eq!(strike(20, 4, &[4, 5]).await[1], STATUS_WAR_CONFIRM);
    let second = strike(20, 4, &[4]).await;
    assert_eq!(second[1], STATUS_OK);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
    let cost = |r: &[u8]| i64::from(u16::from_le_bytes([r[8], r[9]]));
    assert_eq!(ap, 100 - cost(&first) - cost(&second));
    let rows: Vec<(i64,i64)> = sqlx::query_as("SELECT faction_b,war_id FROM diplomacy_wars WHERE faction_a=1 ORDER BY faction_b")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(rows, [(2,1), (4,2), (5,1)]);
    let b = state.board.read();
    for x in [11, 20] { assert_eq!(b.cells[b.idx(x,10)].faction_id, 1); }
}


#[tokio::test]
async fn batch_reinforce_charges_remaining_layers_and_persists_final_cell_once() {
    use crate::protocol::{ClientBatchActionMsg, OP_CLIENT_BATCH_ACTION};
    let state = setup_alliance_paint().await;
    state.cost_config.write().reinforce_cost = 3;
    let frame = [OP_CLIENT_BATCH_ACTION, 15, 0, 10, 0, 2, 42, 0, 1, 0, 0, 0,
                 1, 0, 6, 1, 15, 0, 3, 0, 1];
    let send = |msg| process_cell_action_for_user(&state, "127.0.0.1", 1, msg);
    // 開始層不足、目標上限超過、支援無効、所属・領有者変更、AP上限不足。
    for (index, value) in [(20, 2), (14, 101), (15, 0x81), (12, 2), (18, 1), (16, 14)] {
        let mut bad = frame;
        bad[index] = value;
        assert_eq!(send(ClientBatchActionMsg::decode(&bad).unwrap().action).await[1], STATUS_ERROR);
    }
    // 旧形式は目標が6層でも1層だけ増える。
    let legacy = ClientBatchActionMsg::decode(&frame[..20]).unwrap().action;
    assert_eq!(send(ClientActionMsg { mode: ActionMode::Paint, ..legacy }).await[1], STATUS_OK);
    {
        let b = state.board.read();
        let cell = b.cells[b.idx(15, 10)];
        assert_eq!((cell.layers, cell.color_id), (2, 3));
    }
    let batch = ClientBatchActionMsg::decode(&frame).unwrap();
    let (reply, log) = process_cell_action_batch_with_discount(
        &state, "127.0.0.1", 1, batch.action, false, batch.batch_id, &mut None, None,
    ).await;
    assert_eq!(reply[1], STATUS_OK, "{}", String::from_utf8_lossy(&reply));
    assert_eq!(&reply[8..10], &[12, 0]);
    assert_eq!(&reply[reply.len()-3..], &[3, 0, 6]);
    let log = log.unwrap();
    assert_eq!((log.faction_id, log.cost), (3, 12));
    assert!(log.single_summary.contains("6層 (-12 AP)"));
    assert_eq!(send(batch.action).await[1], STATUS_ERROR);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap, 85);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT data FROM chunks WHERE season_id=1 AND chunk_id=0")
        .fetch_one(&state.pool).await.unwrap();
    let b = state.board.read();
    let cell = b.cells[b.idx(15, 10)];
    assert_eq!((cell.faction_id, cell.color_id, cell.layers), (3, 3, 6));
    assert_eq!(stored, b.extract_chunk_bytes(0));
}

#[tokio::test]
async fn batch_reinforce_last_layer_checks_the_sent_start_before_charging() {
    use crate::protocol::{ClientBatchActionMsg, OP_CLIENT_BATCH_ACTION};
    for recaptured in [true, false] {
        let state = setup_alliance_paint().await;
        let idx = state.board.read().idx(10, 10);
        assert_eq!(state.board.read().cells[idx].layers, 1);
        // 1→100の計画後に味方が99まで強化。受信した要求は奪還処理が終わるまで保留する。
        state.board.write().cells[idx].layers = 99;
        let frame = [OP_CLIENT_BATCH_ACTION, 10, 0, 10, 0, 2, 42, 0, 1, 0, 0, 0,
                     1, 0, 100, 1, 1, 0, 1, 0, 99];
        let action = ClientBatchActionMsg::decode(&frame).unwrap().action;
        let (release, gate) = tokio::sync::oneshot::channel();
        let process = async {
            gate.await.unwrap();
            process_cell_action_for_user(&state, "127.0.0.1", 1, action).await
        };
        let update = async {
            if recaptured {
                let mut b = state.board.write();
                b.cells[idx].faction_id = 2;
                b.cells[idx].layers = 1;
                b.cells[idx].faction_id = 1;
            }
            release.send(()).unwrap();
        };
        let (reply, ()) = tokio::join!(process, update);
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        let cell = state.board.read().cells[idx];
        if recaptured {
            assert_eq!(reply[1], STATUS_ERROR);
            assert!(String::from_utf8_lossy(&reply).contains("再見積もり"));
            assert_eq!((ap, cell.layers, cell.color_id), (100, 1, 1));
        } else {
            assert_eq!(reply[1], STATUS_OK);
            assert_eq!((ap, cell.layers, cell.color_id), (99, 100, 42));
        }
    }
}

#[tokio::test]
async fn batch_reinforce_rejects_cost_overflow_and_insufficient_ap_without_partial_paint() {
    let state = setup_alliance_paint().await;
    let msg = ClientActionMsg {
        x: 10, y: 10, mode: ActionMode::PaintColored, color_id: 42,
        confirm_war: None, expected_faction_id: Some(1),
        condition: Some(PaintCondition {
            reinforce_only: true, expected_owner: Some(1), target_layers: 100,
            start_layers: Some(1), max_cost_ap: Some(u16::MAX), ..Default::default()
        }),
    };
    for cost in [u16::MAX, 2, 1] {
        state.cost_config.write().reinforce_cost = cost;
        let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
        if cost == u16::MAX {
            assert!(String::from_utf8_lossy(&reply).contains("消費APが上限"));
        }
        let ok = cost == 1;
        assert_eq!(reply[1], if ok { STATUS_OK } else { STATUS_ERROR });
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        let b = state.board.read();
        let cell = b.cells[b.idx(10, 10)];
        assert_eq!((ap, cell.layers, cell.color_id), if ok { (1, 100, 42) } else { (100, 1, 1) });
    }
}

#[tokio::test]
async fn reinforce_allied_land_preserves_owner_and_color() {
    let state = setup_alliance_paint().await;
    let mut msg = ClientActionMsg {
        x: 15, y: 10, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: Some(1),
        condition: Some(PaintCondition { disable_alliance_support: true, ..Default::default() }),
    };
    let send = |msg| process_cell_action_for_user(&state, "127.0.0.1", 1, msg);
    assert_eq!(send(msg).await[1], STATUS_ERROR);
    msg.condition = Some(PaintCondition {
        reinforce_only: true, expected_owner: Some(3), target_layers: 2, ..Default::default()
    });
    // 送信内容を固定してから別の同盟国または自国へ割譲。処理時に受益国を変更しない。
    sqlx::query("INSERT INTO alliance_members(alliance_id, season_id, faction_id, designated) VALUES(1,1,2,0)")
        .execute(&state.pool).await.unwrap();
    for owner in [2, 1] {
        {
            let mut board = state.board.write();
            let idx = board.idx(15, 10);
            board.cells[idx].faction_id = owner;
        }
        assert_eq!(send(msg).await[1], STATUS_ERROR);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1")
            .fetch_one(&state.pool).await.unwrap(), 100);
        let board = state.board.read();
        let cell = board.cells[board.idx(15, 10)];
        assert_eq!((cell.faction_id, cell.layers), (owner, 1));
    }
    {
        let mut board = state.board.write();
        let idx = board.idx(15, 10);
        board.cells[idx].faction_id = 3;
    }
    let reply = send(msg).await;
    assert_eq!(reply[1], STATUS_OK, "{}", String::from_utf8_lossy(&reply));
    assert_eq!(send(msg).await[1], STATUS_ERROR);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap, 100 - i64::from(crate::board::CostConfig::default().reinforce_cost));
    let board = state.board.read();
    let cell = board.cells[board.idx(15, 10)];
    assert_eq!((cell.faction_id, cell.color_id, cell.layers), (3, 3, 2));
    assert!(cell.is_core());
}

#[tokio::test]
async fn alliance_paint_assigns_the_cell_to_the_route_owner_and_charges_the_player() {
    let state = setup_alliance_paint().await;
    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
                 VALUES (1,1,2,?,50), (1,2,3,?,50)")
        .bind(&now).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
                 SELECT 50, faction_id, 'ally', id, 1, 1 FROM alliance_members WHERE alliance_id=1")
        .execute(&state.pool).await.unwrap();
    // 勢力3の(15,10)だけが隣接する敵マス。
    {
        let mut board = state.board.write();
        let idx = board.idx(16,10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(16,10);
    }
    let mut msg = ClientActionMsg {
        x: 16, y: 10, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: Some(1),
        condition: Some(PaintCondition { disable_alliance_support: true, ..Default::default() }),
    };
    let rejected = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
    assert_eq!(rejected[1], STATUS_ERROR);
    // 見積もり後に自国の隣接が増えた場合と、失われた場合。
    for (neighbor, expected) in [(1, 3), (0, 1)] {
        {
            let mut board = state.board.write();
            let idx = board.idx(17, 10);
            board.cells[idx].faction_id = neighbor;
            board.cells[idx].set_core(neighbor == 1);
            board.mark_chunk_dirty(17, 10);
        }
        msg.condition = Some(PaintCondition { expected_owner: Some(expected), ..Default::default() });
        let result = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
        assert_eq!(result[1], STATUS_ERROR);
        assert!(String::from_utf8_lossy(&result).contains("再見積もり"));
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 100);
        let board = state.board.read();
        assert_eq!(board.cells[board.idx(16,10)].faction_id, 2);
    }
    msg.condition = Some(PaintCondition { expected_owner: Some(3), ..Default::default() });
    use crate::ws::connection::{finish_client_batch_end, ActiveBatchEndContext, BatchEndOutcome};
    let mut discount = None;
    let (accepted, log) = process_cell_action_batch_with_discount(
        &state, "127.0.0.1", 1, msg, false, 42, &mut discount, None,
    ).await;
    assert_eq!(accepted[1], STATUS_OK);
    assert!(discount.is_none());
    let log = log.unwrap();
    assert_eq!(log.faction_id, 3);
    let mut end = ActiveBatchEndContext::from_log(42, &log);
    assert_eq!(end.as_ref().unwrap().faction_id, 1);
    let mut active = Some(ActivePaintBatch::from_first(42, log));
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    assert_eq!(finish_client_batch_end(&state, 42, &mut active, &mut discount, &mut end, Some(&tx)).await,
        BatchEndOutcome::Handled);
    let ack: serde_json::Value = serde_json::from_slice(&rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ack["batch_id"], 42);
    assert_eq!(ack["user_id"], 1);
    assert_eq!(ack["faction_id"], 1);
    assert!(rx.try_recv().is_err());
    let cell = { let b = state.board.read(); b.cells[b.idx(16,10)] };
    assert_eq!((cell.faction_id, cell.color_id), (3,3));
    let stats: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT f.territory_count, u.ap FROM factions f JOIN users u ON u.faction_id=f.id
         WHERE f.id IN (1,3) ORDER BY f.id")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(stats[0].0, 2);
    assert!(stats[0].1 < 100);
    assert_eq!(stats[1], (2,100));
}

#[tokio::test]
async fn ally_expected_owner_mismatch_takes_precedence_over_target_layers_reached() {
    let state = setup_alliance_paint().await;
    {
        let mut board = state.board.write();
        let idx = board.idx(16, 10);
        // 味方が自国領1層として先取りした状態
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.mark_chunk_dirty(16, 10);
    }

    let mismatch_msg = ClientActionMsg {
        x: 16,
        y: 10,
        mode: ActionMode::Paint,
        color_id: 1,
        confirm_war: None,
        expected_faction_id: Some(1),
        condition: Some(PaintCondition {
            target_layers: 1,
            expected_owner: Some(3),
            ..Default::default()
        }),
    };
    let res = process_cell_action_for_user(&state, "127.0.0.1", 1, mismatch_msg).await;
    assert_eq!(res[1], STATUS_ERROR);
    let text = String::from_utf8_lossy(&res);
    assert!(
        text.contains("領有者が変わりました"),
        "expected owner mismatch error, got: {text}"
    );
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap, 100);
    let cell = {
        let b = state.board.read();
        b.cells[b.idx(16, 10)]
    };
    assert_eq!((cell.faction_id, cell.layers), (1, 1));

    // 対照ケース: 予定領有者が一致する通常の目標層到達済み判定は維持される
    let matched_msg = ClientActionMsg {
        condition: Some(PaintCondition {
            target_layers: 1,
            expected_owner: Some(1),
            ..Default::default()
        }),
        ..mismatch_msg
    };
    let res_ok_skip = process_cell_action_for_user(&state, "127.0.0.1", 1, matched_msg).await;
    assert_eq!(res_ok_skip[1], STATUS_ERROR);
    let text_skip = String::from_utf8_lossy(&res_ok_skip);
    assert!(
        text_skip.contains("目標1層に到達済みです"),
        "expected target layers reached error, got: {text_skip}"
    );
}

#[tokio::test]
async fn optional_invitation_requires_an_immediate_opponent() {
    for blocked in ["truce", "war", "open"] {
        let state = setup_alliance_paint().await;
        sqlx::query("UPDATE factions SET territory_count=2,core_count=2 WHERE id=2")
            .execute(&state.pool).await.unwrap();
        {
            let mut board = state.board.write();
            let i = board.idx(12, 10);
            board.cells[i] = board.cells[board.idx(11, 10)];
            board.cells[i].set_core(true);
            board.mark_chunk_dirty(12, 10);
        }
        if blocked == "truce" {
            sqlx::query("INSERT INTO diplomacy_truces VALUES(1,2,3,5,'2026')").execute(&state.pool).await.unwrap();
        } else if blocked == "war" {
            sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
                VALUES(1,2,3,'2026',99)").execute(&state.pool).await.unwrap();
        }
        let mut rx = state.broadcast_tx.subscribe();
        state.init_vapid_keys().await.unwrap();
        let mut pushes = state.take_push_receiver().unwrap();
        let res = process_cell_action_for_user(&state, "127.0.0.1", 1, ClientActionMsg {
            x: 11, y: 10, mode: ActionMode::Paint, color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(
                crate::db::wars::compute_war_scope_version(&[2], &[]))),
            expected_faction_id: None, condition: None,
        }).await;
        assert_eq!(res[1], STATUS_OK);
        let title = if blocked == "open" { "参戦要請" } else { "開戦のお知らせ" };
        let titles: Vec<String> = sqlx::query_scalar("SELECT title FROM user_notifications WHERE user_id=3 AND kind='war'")
            .fetch_all(&state.pool).await.unwrap();
        assert_eq!(titles, [title]);
        let mut sent = Vec::new();
        while let Ok(job) = pushes.try_recv() {
            if job.user_ids.contains(&3) { sent.push(job.payload.title); }
        }
        assert_eq!(sent, [title]);
        let mut seen = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() != Some(&crate::protocol::OP_SERVER_EVENT_JSON) { continue; }
            let e: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if e["type"] == "war_declared" {
                assert_eq!(e[if blocked == "open" { "attacker_allies" } else { "unavailable_allies" }], serde_json::json!([3]));
                seen = true;
            }
        }
        assert!(seen);
        if blocked == "truce" {
            sqlx::query("DELETE FROM diplomacy_truces").execute(&state.pool).await.unwrap();
            assert!(crate::db::wars::join_invited(&mut *state.pool.acquire().await.unwrap(), 1, 1, 3, "2027").await.unwrap());
        }
    }
}

#[tokio::test]
async fn first_strike_extinction_suppresses_call_to_arms_only_when_campaign_ends() {
    let state = setup_alliance_paint().await;
    // ケース1: 勢力1 -> 勢力2（防衛同盟なし）を初撃滅亡 -> 戦役は終了するため参戦要請は出ない
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let r1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);

    // WS の war_declared イベントに campaign_ended=true が付与されていること
    let mut saw_war_ended = false;
    let mut saw_extinct = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.len() > 1 && frame[0] == crate::protocol::OP_SERVER_EVENT_JSON {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if v["type"] == "war_declared" && v["defender_faction_id"] == 2 {
                assert_eq!(v["campaign_ended"], serde_json::json!(true));
                assert_eq!(v["attacker_allies"], serde_json::json!([]));
                assert_eq!(v["defender_allies"], serde_json::json!([]));
                saw_war_ended = true;
            }
            if v["type"] == "faction_extinct" && v["faction_id"] == 2 {
                saw_extinct = true;
            }
        }
    }
    assert!(saw_war_ended, "war_declared イベントが配信されるべき");
    assert!(saw_extinct, "faction_extinct イベントが配信されるべき");

    // 攻撃側同盟 (uid=3) へ「参戦要請」の保存通知は作成されないこと（当事者の開戦通知は維持）
    let ally_cta_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 3 AND title = '参戦要請'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(ally_cta_cnt, 0);
    let direct_war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 2 AND title = '開戦！'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(direct_war_cnt, 1);

    // ケース2: 勢力1 -> 勢力4（防衛同盟5あり）を初撃滅亡 -> 勢力5との戦役が残るため参戦要請が出る
    let mut bcast_rx2 = state.broadcast_tx.subscribe();
    let r2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 20,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(4, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[4,5], &[]))), expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);

    let mut saw_active_war = false;
    while let Ok(frame) = bcast_rx2.try_recv() {
        if frame.len() > 1 && frame[0] == crate::protocol::OP_SERVER_EVENT_JSON {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if v["type"] == "war_declared" && v["defender_faction_id"] == 4 {
                assert!(v.get("campaign_ended").is_none());
                assert_eq!(v["attacker_allies"], serde_json::json!([3]));
                assert_eq!(v["defender_allies"], serde_json::json!([5]));
                saw_active_war = true;
            }
        }
    }
    assert!(saw_active_war);
    let ally_cta_cnt_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 3 AND title = '参戦要請'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(ally_cta_cnt_after, 1);
}

#[tokio::test]
async fn conditional_batch_reinforce_respects_target_layers_and_never_turns_into_capture() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1 (10,10: 2層, 10,11: 中核) と 勢力2 (11,10: 中核) を配置
    let idx_target = board.idx(10, 10);
    board.cells[idx_target].faction_id = 1;
    board.cells[idx_target].color_id = 1;
    board.cells[idx_target].layers = 2;

    let idx_f1_core = board.idx(10, 11);
    board.cells[idx_f1_core].faction_id = 1;
    board.cells[idx_f1_core].color_id = 1;
    board.cells[idx_f1_core].layers = 1;
    board.cells[idx_f1_core].set_core(true);

    let idx_f2_core = board.idx(11, 10);
    board.cells[idx_f2_core].faction_id = 2;
    board.cells[idx_f2_core].color_id = 2;
    board.cells[idx_f2_core].layers = 1;
    board.cells[idx_f2_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    for (fid, name, color) in [(1i64, "A", 1i64), (2i64, "B", 2i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, 2, 1, 1)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (uid, uname) in [(1i64, "u1"), (2i64, "ally")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (?, ?, 'h', 1, 50, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 1) 味方(uid=2)が先に (10,10) を 2層→3層 へ補強する
    let ally_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                start_layers: None,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(ally_reply[1], STATUS_OK);
    assert_eq!(state.board.read().cells[idx_target].layers, 3);

    // 2) 後続の u1 が目標3層・重ね塗り限定で送った操作は、既に3層到達済みのため無変更スキップし AP を消費しない
    let skipped_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                start_layers: None,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(skipped_reply[1], STATUS_ERROR);
    assert_eq!(u16::from_le_bytes([skipped_reply[8], skipped_reply[9]]), 0);
    assert_eq!(state.board.read().cells[idx_target].layers, 3);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        50
    );

    // 3) 所有者が敵勢力(2)に変わった場合も、重ね塗り限定のため奪取や開戦確認に化けず AP を消費しない
    {
        let mut b = state.board.write();
        b.cells[idx_target].faction_id = 2;
        b.cells[idx_target].color_id = 2;
        b.cells[idx_target].layers = 1;
    }
    let owner_changed_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: None,
                target_layers: 3,
                start_layers: None,
                reinforce_only: true,
            }),
        },
    )
    .await;
    assert_eq!(owner_changed_reply[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[idx_target].faction_id, 2);
    assert_eq!(state.board.read().cells[idx_target].layers, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        50
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn first_strike_extinction_action_result_carries_extinct_faction_id() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    for (x, y, fid, cid) in [(10usize, 10usize, 1u16, 1u8), (11, 10, 2, 2)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    for (uid, name, fid) in [(1i64, "ext_att", 1i64), (2, "ext_def", 2)] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)")
            .bind(uid)
            .bind(name)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, 1, 1, 1)")
            .bind(fid)
            .bind(format!("ExtF{}", fid))
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: Some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))),
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let target_faction = u16::from_le_bytes([reply[6], reply[7]]);
    assert_eq!(
        target_faction, 2,
        "開戦と同時に相手勢力が滅亡した成功応答では target_faction に滅亡勢力IDを載せるべき"
    );
}

#[tokio::test]
async fn ally_support_capture_clears_old_painter_and_matches_ranking_and_db() {
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, layers: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = layers;
        b.cells[idx].set_core(core);
    };
    // 勢力1（操作者）: (1,1) のみ
    set_cell(&mut board, 1, 1, 1, 1, 1, true);
    board.set_painter_in_place(1, 1, 1);
    // 勢力2（同盟国）: (10,10)
    set_cell(&mut board, 10, 10, 2, 2, 1, true);
    board.set_painter_in_place(10, 10, 2);
    // 勢力3（敵）: (11,10) に旧敵塗り手 uid=3
    set_cell(&mut board, 11, 10, 3, 3, 1, false);
    board.set_painter_in_place(11, 10, 3);
    set_cell(&mut board, 12, 10, 3, 3, 1, true);
    board.set_painter_in_place(12, 10, 3);
    // 空き地 (2,1): 自力取得の対照セル
    let now = crate::db::now_rfc3339();
    for (uid, fid, name) in [(1i64, 1i64, "u1"), (2i64, 2i64, "u2"), (3i64, 3i64, "u3")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)")
            .bind(fid)
            .bind(format!("F{}", fid))
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    // 1-2 同盟、1-3 戦争、2-3 戦争（同一戦役 war_id=50）
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '同盟1', 10)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (alliance_id, season_id, faction_id, designated) VALUES (1, 1, 1, 1), (1, 1, 2, 0)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at, war_id) VALUES (1, 1, 3, ?, 50), (1, 2, 3, ?, 50)")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) SELECT 50, faction_id, 'ally', id, 1, 1 FROM alliance_members WHERE alliance_id = 1")
        .execute(&pool)
        .await
        .unwrap();

    let state = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    // 初期盤面と塗り手を DB に保存（DB再読込確認の前提）
    {
        let board = state.board.read();
        let chunk_payloads = board.extract_chunks_bytes_with_diffs(&[]);
        let painter_payloads: Vec<(usize, Vec<u8>)> =
            vec![(0, board.extract_painter_chunk_bytes(0))];
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        if !chunk_payloads.is_empty() {
            crate::db::save_chunks_in_tx(&mut tx, 1, &chunk_payloads).await.unwrap();
        }
        crate::db::save_painter_chunks_in_tx(&mut tx, 1, &painter_payloads).await.unwrap();
        tx.commit().await.unwrap();
    }

    // 1) 同盟支援で旧敵塗り手(uid=3)のいる (11,10) を同盟国(fid=2)帰属で奪取
    let ally_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: Some(PaintCondition {
                disable_alliance_support: false,
                ..Default::default()
            }),
        },
    )
    .await;
    assert_eq!(
        ally_reply[1],
        STATUS_OK,
        "ally support failed: {}",
        String::from_utf8_lossy(&ally_reply[10..])
    );
    let len = u16::from_le_bytes([ally_reply[10], ally_reply[11]]) as usize;
    assert_eq!(&ally_reply[12..12 + len], b"support:2");
    assert!(crate::protocol::decode_action_result_ap_version(&ally_reply).is_some());
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 2);
        assert_eq!(
            b.painter_at(11, 10),
            0,
            "同盟支援で同盟国に帰属したセルの旧敵塗り手はクリアされ、操作者UIDも入らないこと"
        );
    }

    // 2) 対照: 自力取得 (2,1) は操作者 uid=1 が塗り手になる
    let self_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 2,
            y: 1,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(self_reply[1], STATUS_OK);
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(2, 1)].faction_id, 1);
        assert_eq!(b.painter_at(2, 1), 1);
        let counts = b.collect_painter_counts();
        assert_eq!(counts.get(&1).copied().unwrap_or(0), 2, "自勢力初期1 + 自力取得1 のみ");
        assert_eq!(counts.get(&2).copied().unwrap_or(0), 1, "同盟支援分は誰の個人保有数にも加算しない");
        assert_eq!(counts.get(&3).copied().unwrap_or(0), 1, "奪われた (11,10) の旧敵塗り手カウントは消える");
    }

    // 3) DBから塗り手チャンクを再読込しても一致すること
    let mut reloaded = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let saved_painters: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT chunk_id, data FROM cell_painter_chunks WHERE season_id = 1")
            .fetch_all(&pool)
            .await
            .unwrap();
    for (cid, blob) in saved_painters {
        reloaded.load_painter_chunk_bytes(cid as usize, &blob).unwrap();
    }
    assert_eq!(reloaded.painter_at(11, 10), 0);
    assert_eq!(reloaded.painter_at(2, 1), 1);
}

#[tokio::test]
async fn suzerain_support_rejoin_preserves_only_protectorate_seat() {
    for (rejoin, release, owner) in [
        (false, false, 2),
        (false, true, 2),
        (true, false, 4),
        (true, true, 3),
    ] {
        let pool = init_memory_db().await.unwrap();
        let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
        for (fid, x, y) in [(1, 1, 1), (2, 10, 10), (3, 12, 10), (4, 11, 11)] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = fid as u8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
            sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(?1,?2,'h',50,?1,'2026')")
                .bind(fid).bind(format!("U{fid}")).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?1,1,?2,?1,?1,'2026')")
                .bind(fid).bind(format!("F{fid}")).execute(&pool).await.unwrap();
            sqlx::query(
                "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?1,?1,'2026')",
            )
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        }
        let idx = board.idx(11, 10);
        board.cells[idx].faction_id = 3;
        board.cells[idx].layers = 1;
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'ST',1)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,2)",
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,1,4,'2026')",
        ] { sqlx::query(sql).execute(&pool).await.unwrap(); }
        {
            let mut db = pool.acquire().await.unwrap();
            let war = crate::db::wars::declare(&mut db, 1, 3, 4, "2026")
                .await
                .unwrap();
            assert!(crate::db::wars::join_invited(&mut db, 1, war, 2, "2026")
                .await
                .unwrap());
        }
        if rejoin {
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=1")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1)",
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        if release {
            sqlx::query("DELETE FROM protectorates")
                .execute(&pool)
                .await
                .unwrap();
        }
        let ids = crate::db::support::for_action(&pool, 1, 1, 3)
            .await
            .unwrap();
        let all = crate::db::support::load(&pool, 1, &Default::default())
            .await
            .unwrap();
        assert_eq!(ids.as_deref(), all.get(&(1, 3)).map(|v| v.as_ref()));
        let state = AppState::new(
            test_config(),
            pool,
            board,
            MapGenParams::default_with_seed(1),
            1,
        );
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let result = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 11,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None,
                expected_faction_id: Some(1),
                condition: Some(PaintCondition {
                    max_cost_ap: Some(50),
                    ..Default::default()
                }),
            },
        )
        .await;
        assert_eq!(
            result[1] == STATUS_OK,
            owner != 3,
            "{:?}",
            String::from_utf8_lossy(&result)
        );
        assert_eq!(state.board.read().cells[idx].faction_id, owner);
        let ap: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
        assert_eq!(ap[0] < 50, owner != 3);
        assert_eq!(&ap[1..], &[50, 50, 50]);
    }
}

#[tokio::test]
async fn first_strike_extinction_filters_suzerain_notifications_by_surviving_war() {
    for waiting in [true, false] {
        let state = std::sync::Arc::new(setup_alliance_paint().await);
        sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,4,2,'2026')")
            .execute(&state.pool).await.unwrap();
        if waiting {
            sqlx::query("INSERT INTO diplomacy_truces VALUES(1,1,4,3,'2026')")
                .execute(&state.pool)
                .await
                .unwrap();
        }
        let mut rx = state.broadcast_tx.subscribe();
        state.init_vapid_keys().await.unwrap();
        let mut pushes = state.take_push_receiver().unwrap();
        let scope = if waiting {
            crate::db::wars::compute_war_scope_version(&[2], &[4])
        } else {
            crate::db::wars::compute_war_scope_version(&[2, 4], &[])
        };
        let frame = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 11,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: Some(WarConfirm::new(2, 1, 100).with_scope(scope)),
                expected_faction_id: Some(1),
                condition: None,
            },
        )
        .await;
        assert_eq!(frame[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&frame));
        let wars: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a=1 AND faction_b=4",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(wars, i64::from(!waiting));
        let cause: String = sqlx::query_scalar("SELECT payload_json->>'$.reason' FROM timelapse_events
            WHERE kind='protectorate_ended'").fetch_one(&state.pool).await.unwrap();
        assert_eq!(cause, "extinct");

        let users: Vec<i64> = sqlx::query_scalar("SELECT user_id FROM user_notifications WHERE title IN ('参戦要請','保護国の防衛','防衛参戦要請') ORDER BY user_id")
            .fetch_all(&state.pool).await.unwrap();
        assert_eq!(users, if waiting { vec![] } else { vec![4, 5] });
        let mut pushed = Vec::new();
        while let Ok(job) = pushes.try_recv() {
            if matches!(
                job.payload.title.as_str(),
                "参戦要請" | "保護国の防衛" | "防衛参戦要請"
            ) {
                pushed.extend(job.user_ids);
            }
        }
        pushed.sort_unstable();
        assert_eq!(pushed, users);
        let mut seen = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let e: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if e["type"] == "war_declared" {
                    assert_eq!(e["defender_suzerain_id"].as_i64(), (!waiting).then_some(4));
                    assert_eq!(
                        e["defender_suzerain_allies"].as_array().unwrap().len(),
                        usize::from(!waiting)
                    );
                    assert_eq!(e["attacker_allies"], serde_json::json!([]));
                    seen = true;
                }
            }
        }
        assert!(seen);
        if !waiting {
            use axum::{
                extract::{ConnectInfo, Path, State},
                Json,
            };
            for uid in [3, 5] {
                let token = format!("join{uid}");
                sqlx::query("INSERT INTO sessions(token,user_id,expires_at_unix,created_at) VALUES(?,?,unixepoch()+3600,?)")
                    .bind(crate::auth::hash_session_token(&token)).bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
                let mut h = axum::http::HeaderMap::new();
                h.insert("authorization", format!("Bearer {token}").parse().unwrap());
                let res = crate::api::change_campaign(
                    ConnectInfo("127.0.0.1:12121".parse().unwrap()),
                    State(state.clone()),
                    h,
                    Path(1),
                    Json(crate::api::WarAction::Join {
                        expected_immediate: Some(vec![1]),
                        expected_waiting: Some(vec![]),
                    }),
                )
                .await;
                assert_eq!(
                    res.status(),
                    if uid == 5 {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::CONFLICT
                    }
                );
            }
        }
    }
}

#[tokio::test]
async fn recovered_suzerain_controls_indirect_first_strike_block() {
    for survives in [true, false] {
        let state = setup_alliance_paint().await;
        sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                     VALUES(1,3,2,'2026')").execute(&state.pool).await.unwrap();
        let mut board = Board::from_terrain(100,100,&[1;10000]);
        for (x,fid) in [(10,1),(11,2),(15,3),(19,1),(20,4),(30,5)] {
            if fid == 3 && !survives { continue; }
            let i = board.idx(x,10);
            board.cells[i].faction_id = fid;
            board.cells[i].layers = 1;
            board.cells[i].color_id = fid as u8;
            board.cells[i].set_core(true);
            board.mark_chunk_dirty(x,10);
        }
        crate::db::reconcile_board_and_db_on_startup(
            &state.pool,1,&mut board,&state.current_ap_config(),
        ).await.unwrap();
        *state.board.write() = board;
        let relations: i64 = sqlx::query_scalar("SELECT count(*) FROM protectorates WHERE season_id=1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(relations, i64::from(survives));
        let sql = format!("SELECT {}", crate::db::wars::prot_non_aggression_exists_sql("1","1","2"));
        let blocked: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&state.pool).await.unwrap();
        assert_eq!(blocked, survives);
        let result = process_cell_action_for_user(&state,"127.0.0.1",1,ClientActionMsg {
            x:11,y:10,mode:ActionMode::Paint,color_id:1,
            confirm_war:Some(WarConfirm::new(2,1,u16::MAX)
                .with_scope(crate::db::wars::compute_war_scope_version(&[2],&[]))),
            expected_faction_id:None,condition:None,
        }).await;
        assert_eq!(result[1], if survives { STATUS_ERROR } else { STATUS_OK }, "{result:?}");
        let board = state.board.read();
        assert_eq!(board.cells[board.idx(11,10)].faction_id, if survives { 2 } else { 1 });
    }
}

#[tokio::test]
async fn coastal_reinforce_reuses_ports_until_inland_cut() {
    let state = setup_alliance_paint().await;
    state.game_rules.write().paint_burst = 100;
    let mut terrain = vec![1; 10000];
    terrain[2000..2100].fill(0);
    let mut board = Board::from_terrain(100, 100, &terrain);
    for y in 15..20 {
        board.cells[y*100+10].faction_id = 1;
        board.cells[y*100+10].layers = 1;
    }
    board.cells[1510].set_core(true);
    board.mark_chunk_dirty(10,15);
    for x in 10..44 {
        board.cells[2100+x].faction_id = 1;
        board.cells[2100+x].layers = 1;
    }
    *state.board.write() = board;
    sqlx::query("UPDATE users SET ap=10000 WHERE id=1").execute(&state.pool).await.unwrap();
    let paint = |x| process_cell_action_for_user(&state, "127.0.0.1", 1, ClientActionMsg {
        x, y: 21, mode: ActionMode::Paint, color_id: 1, confirm_war: None,
        expected_faction_id: Some(1), condition: None,
    });
    assert_eq!(paint(10).await[1], STATUS_OK);
    let cached = || state.faction_port_seas_cache.get(&1).unwrap().4.clone();
    let first = cached();
    for x in 11..41 {
        let reply = paint(x).await;
        assert_eq!(reply[1], STATUS_OK, "{x}: {}", String::from_utf8_lossy(&reply));
        assert!(std::sync::Arc::ptr_eq(&first, &cached()));
    }
    for (fid, status) in [(0, STATUS_ERROR), (1, STATUS_OK)] {
        {
            let mut b = state.board.write();
            b.cells[1710].faction_id = fid;
            b.mark_chunk_dirty(10,17);
            state.bump_encirclement_port_seas_for_factions(&[1]);
        }
        assert_eq!(paint(41).await[1], status);
        assert!(!std::sync::Arc::ptr_eq(&first, &cached()));
    }
}

#[tokio::test]
async fn manual_enemy_evaluation_reuses_actor_supply() {
    for remote in [false, true] {
        let state = setup_alliance_paint().await;
        if remote {
            let mut b = state.board.write();
            for x in 2..=10 {
                let i = b.idx(x,10);
                b.cells[i].faction_id = 1;
                b.cells[i].layers = 1;
                b.cells[i].set_core(x == 2);
                b.mark_chunk_dirty(x,10);
            }
        }
        crate::board::SUPPLY_SEARCHES.with(|v| v.borrow_mut().clear());
        let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, ClientActionMsg {
            x: 11, y: 10, mode: ActionMode::Paint, color_id: 1,
            confirm_war: None, expected_faction_id: Some(1), condition: None,
        }).await;
        assert_eq!(reply[1], STATUS_WAR_CONFIRM);
        crate::board::SUPPLY_SEARCHES.with(|v| assert_eq!(
            v.borrow().iter().filter(|&&fid| fid == 1).count(), usize::from(remote)));
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 100);
    }
}

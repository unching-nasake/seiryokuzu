use super::super::*;
use crate::board::{Board, PAINTER_CHUNK_BYTE_LEN};
use crate::map_gen::MapGenParams;

#[tokio::test]
async fn sqlite_chunk_persistence_roundtrip() {
    let pool = init_memory_db().await.unwrap();
    let (mut board, params) = load_or_init_board(&pool, 1, Some(999)).await.unwrap();
    assert_eq!(board.width, 250);
    assert_eq!(params.width, 250);

    // 1セル変更してダーティチャンク保存
    let idx = board.idx(120, 210);
    board.cells[idx].terrain = 1;
    board.cells[idx].faction_id = 7;
    board.cells[idx].color_id = 15;
    board.cells[idx].layers = 4;
    board.cells[idx].set_core(true);
    board.mark_chunk_dirty(120, 210);

    let dirty = board.take_dirty_chunks();
    assert_eq!(dirty.len(), 1);
    let payloads: Vec<_> = dirty
        .into_iter()
        .map(|cid| (cid, board.extract_chunk_bytes(cid)))
        .collect();
    save_chunks_batch(&pool, 1, &payloads).await.unwrap();

    // 再ロードして完全一致を検証
    let (reloaded, reloaded_params) = load_or_init_board(&pool, 1, Some(999)).await.unwrap();
    assert_eq!(reloaded_params, params);
    assert_eq!(reloaded.cells[idx], board.cells[idx]);
}

#[tokio::test]
async fn init_and_persist_new_board_in_tx_persists_within_caller_tx() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(42);
    let mut tx = begin_immediate(&pool).await.unwrap();
    let board = init_and_persist_new_board_in_tx(&mut tx, 7, &params)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (reloaded, reloaded_params) = load_or_init_board(&pool, 7, None).await.unwrap();
    assert_eq!(reloaded_params, params);
    assert_eq!(reloaded.width, board.width);
    assert_eq!(reloaded.cells, board.cells);
}

#[tokio::test]
async fn build_new_board_in_memory_and_persist_board_in_tx_roundtrip() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(12345);
    let board = build_new_board_in_memory(&params).unwrap();

    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 8, &params, &board)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (reloaded, reloaded_params) = load_or_init_board(&pool, 8, None).await.unwrap();
    assert_eq!(reloaded_params, params);
    assert_eq!(reloaded.width, board.width);
    assert_eq!(reloaded.cells, board.cells);
}

#[tokio::test]
async fn protectorate_default_preserves_saved_rules_and_running_timer() {
    let pool = init_memory_db().await.unwrap();
    let defaults = load_game_rules(&pool).await.unwrap();
    assert_eq!(defaults.protectorate_rejoin_cooldown_ticks, 100);
    sqlx::query("INSERT INTO protectorate_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,2,17)")
        .execute(&pool).await.unwrap();
    let key = "protectorate_rejoin_cooldown_ticks";
    let mut json = serde_json::to_value(defaults).unwrap();
    json.as_object_mut().unwrap().remove(key);
    for expected in [100, 50, 0] {
        if expected != 100 { json[key] = serde_json::json!(expected); }
        save_setting(&pool, "game_rules", &json.to_string()).await.unwrap();
        assert_eq!(load_game_rules(&pool).await.unwrap().protectorate_rejoin_cooldown_ticks, expected);
        let remaining: i64 = sqlx::query_scalar("SELECT remaining_ticks FROM protectorate_cooldowns WHERE season_id=1 AND faction_id=2")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(remaining, 17);
    }
}

#[tokio::test]
async fn new_db_territory_defaults_do_not_override_saved_rules() {
    let pool = init_memory_db().await.unwrap();
    let defaults = load_game_rules(&pool).await.unwrap();
    assert_eq!(defaults.max_layers, 100);
    assert_eq!(defaults.initial_core_quota, 100);
    assert_eq!(defaults.assimilation_max_distance, 1);
    assert_eq!(defaults.overseas_assimilation_max_distance, 150);
    assert_eq!(defaults.encirclement_capture_ticks, 10);

    let existing = crate::board::GameRulesConfig {
        max_layers: 10,
        initial_core_quota: 500,
        assimilation_max_distance: 5,
        encirclement_capture_ticks: 5,
        ..defaults
    };
    save_setting(&pool, "game_rules", &serde_json::to_string(&existing).unwrap()).await.unwrap();
    assert_eq!(load_game_rules(&pool).await.unwrap(), existing);
}

#[tokio::test]
async fn load_game_rules_rejects_each_missing_required_field() {
    let pool = init_memory_db().await.unwrap();
    let defaults = crate::board::GameRulesConfig::default();
    let complete = serde_json::to_value(defaults).unwrap();
    save_setting(&pool, "game_rules", &complete.to_string()).await.unwrap();
    assert_eq!(load_game_rules(&pool).await.unwrap(), defaults);

    let mut legacy = complete.clone();
    legacy.as_object_mut().unwrap().remove("faction_max_members");
    save_setting(&pool, "game_rules", &legacy.to_string()).await.unwrap();
    assert_eq!(load_game_rules(&pool).await.unwrap(), defaults);

    let mut legacy_prot_rank = complete.clone();
    legacy_prot_rank
        .as_object_mut()
        .unwrap()
        .remove("protectorate_suzerain_rank_limit");
    save_setting(&pool, "game_rules", &legacy_prot_rank.to_string())
        .await
        .unwrap();
    let loaded_prot_rank = load_game_rules(&pool).await.unwrap();
    assert_eq!(loaded_prot_rank.protectorate_suzerain_rank_limit, 5);
    assert_eq!(loaded_prot_rank, defaults);

    for field in [
        "timelapse_retention",
        "alliance_max_members",
        "alliance_rejoin_cooldown_ticks",
        "assimilation_max_distance",
        "overseas_assimilation_max_distance",
        "ceasefire_duration_ticks",
        "faction_protection_ticks",
    ] {
        let mut rules = complete.clone();
        rules.as_object_mut().unwrap().remove(field).unwrap();
        save_setting(&pool, "game_rules", &rules.to_string()).await.unwrap();
        let error = load_game_rules(&pool).await.unwrap_err();
        assert!(error.contains(field), "{field}: {error}");
    }
}

#[tokio::test]
async fn strict_config_loaders_reject_corrupt_values_and_db_errors() {
    let pool = init_memory_db().await.unwrap();

    // 未設定時はデフォルト値
    assert_eq!(load_ap_config(&pool).await.unwrap(), crate::state::ApConfig::default());
    assert_eq!(load_cost_config(&pool).await.unwrap(), crate::board::CostConfig::default());
    assert_eq!(load_game_rules(&pool).await.unwrap(), crate::board::GameRulesConfig::default());
    assert_eq!(
        load_faction_name_max_len(&pool).await.unwrap(),
        16
    );

    for invalid in ["1", "17", "40"] {
        save_setting(&pool, "faction_name_max_len", invalid).await.unwrap();
        assert!(load_faction_name_max_len(&pool).await.is_err());
    }

    for rate in [0.5, 11.0, 10.5, -0.5] {
        let cost = crate::board::CostConfig {
            core_distance_rate: rate,
            ..Default::default()
        };
        save_setting(&pool, "cost_config", &serde_json::to_string(&cost).unwrap()).await.unwrap();
        assert!(load_cost_config(&pool).await.is_err());
    }
    let rules = crate::board::GameRulesConfig { initial_core_quota: 0, ..Default::default() };
    save_setting(&pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    assert!(load_game_rules(&pool).await.is_err());

    // 旧基準（最大中核距離999マス想定）で保存された設定は起動互換のため読み込みを許容する
    let legacy_cost = crate::board::CostConfig {
        claim_cost: 50,
        enemy_core_multiplier: 11.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..Default::default()
    };
    assert!(legacy_cost.validate().is_err());
    save_setting(&pool, "cost_config", &serde_json::to_string(&legacy_cost).unwrap())
        .await
        .unwrap();
    assert_eq!(load_cost_config(&pool).await.unwrap(), legacy_cost);

    // 不正 JSON・範囲外値は Err
    save_setting(&pool, "ap_config", "{bad json").await.unwrap();
    assert!(load_ap_config(&pool).await.is_err());

    save_setting(&pool, "cost_config", r#"{"claim_cost":0}"#).await.unwrap();
    assert!(load_cost_config(&pool).await.is_err());

    save_setting(&pool, "game_rules", "{}").await.unwrap();
    assert!(load_game_rules(&pool).await.is_err());

    save_setting(&pool, "faction_name_max_len", "999").await.unwrap();
    assert!(load_faction_name_max_len(&pool).await.is_err());

    // game_title: デフォルト・正常値・異常値
    assert_eq!(load_game_title(&pool).await.unwrap(), crate::state::DEFAULT_GAME_TITLE);
    save_setting(&pool, "game_title", "  カスタム勢力図  ").await.unwrap();
    assert_eq!(load_game_title(&pool).await.unwrap(), "カスタム勢力図");
    save_setting(&pool, "game_title", "   ").await.unwrap();
    assert!(load_game_title(&pool).await.is_err());
    save_setting(&pool, "game_title", &"あ".repeat(33)).await.unwrap();
    assert!(load_game_title(&pool).await.is_err());
    save_setting(&pool, "game_title", "不正\nタイトル").await.unwrap();
    assert!(load_game_title(&pool).await.is_err());

    // クローズ済みプールは Err
    pool.close().await;
    assert!(load_ap_config(&pool).await.is_err());
    assert!(load_cost_config(&pool).await.is_err());
    assert!(load_game_rules(&pool).await.is_err());
    assert!(load_faction_name_max_len(&pool).await.is_err());
    assert!(load_game_title(&pool).await.is_err());
}

#[tokio::test]
async fn load_or_init_board_rejects_corrupt_or_incomplete_board_without_overwriting() {
    // 1. チャンク欠損時はエラーを返し、残存チャンクやメタデータを上書きしない
    let pool = init_memory_db().await.unwrap();
    let (board, params) = load_or_init_board(&pool, 1, Some(123)).await.unwrap();
    let total_chunks = board.total_chunks;

    let target_cid = 0i64;
    let saved_blob: Vec<u8> = sqlx::query_scalar(
        "SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?",
    )
    .bind(target_cid)
    .fetch_one(&pool)
    .await
    .unwrap();

    sqlx::query("DELETE FROM chunks WHERE season_id = 1 AND chunk_id = ?")
        .bind((total_chunks - 1) as i64)
        .execute(&pool)
        .await
        .unwrap();

    let err = load_or_init_board(&pool, 1, Some(999))
        .await
        .err()
        .expect("チャンク欠損時は Err を返す必要があります");
    assert!(err.contains("チャンク数"), "err={}", err);

    let after_blob: Vec<u8> = sqlx::query_scalar(
        "SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?",
    )
    .bind(target_cid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(after_blob, saved_blob, "既存チャンクが上書きされてはいけません");
    let after_seed: i64 =
        sqlx::query_scalar("SELECT seed FROM season_map_meta WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_seed as u64, params.seed);

    // 2. チャンクサイズ不正時も Err
    let pool2 = init_memory_db().await.unwrap();
    let _ = load_or_init_board(&pool2, 1, Some(456)).await.unwrap();
    sqlx::query("UPDATE chunks SET data = X'010203' WHERE season_id = 1 AND chunk_id = 0")
        .execute(&pool2)
        .await
        .unwrap();
    assert!(load_or_init_board(&pool2, 1, Some(999)).await.is_err());

    // 3. season_map_meta 不正時も Err
    let pool3 = init_memory_db().await.unwrap();
    let _ = load_or_init_board(&pool3, 1, Some(789)).await.unwrap();
    sqlx::query("UPDATE season_map_meta SET board_width = 9999 WHERE season_id = 1")
        .execute(&pool3)
        .await
        .unwrap();
    assert!(load_or_init_board(&pool3, 1, Some(999)).await.is_err());

    // 4. season_map_meta 欠損かつ chunks 残存時も Err
    let pool4 = init_memory_db().await.unwrap();
    let _ = load_or_init_board(&pool4, 1, Some(321)).await.unwrap();
    sqlx::query("DELETE FROM season_map_meta WHERE season_id = 1")
        .execute(&pool4)
        .await
        .unwrap();
    let err4 = load_or_init_board(&pool4, 1, Some(999))
        .await
        .err()
        .expect("メタ欠損＆チャンク残存時は Err を返す必要があります");
    assert!(err4.contains("マップメタデータが欠損"), "err={}", err4);

    // 5. season_map_meta の負のシード値も Err
    let pool5 = init_memory_db().await.unwrap();
    let _ = load_or_init_board(&pool5, 1, Some(321)).await.unwrap();
    sqlx::query("UPDATE season_map_meta SET seed = -1 WHERE season_id = 1")
        .execute(&pool5)
        .await
        .unwrap();
    let err5 = load_existing_board_only(&pool5, 1)
        .await
        .err()
        .expect("負のシード値時は Err を返す必要があります");
    assert!(err5.contains("シード値が不正"), "err={}", err5);
}

#[tokio::test]
async fn reset_season_entities_in_tx_resets_autoincrement_to_prevent_u16_exhaustion() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (65535, 1, 'F_max', 1, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO player_logs (season_id, user_id, username, faction_id, category, summary, created_at) VALUES (1, 0, 'システム', 0, 'system', 'keep seq', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = begin_immediate(&pool).await.unwrap();
    for sql in [
        "INSERT INTO war_wait VALUES(1,1,2)",
        "INSERT INTO war_members(war_id,fid,name,attacking,joined) VALUES(1,1,'old',1,1)",
        "INSERT INTO war_offers(war_id,sender,recipient) VALUES(1,1,2)",
        "INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES(1,1,1,2,30)",
        "INSERT INTO ceasefire_cooldowns VALUES(1,0,1,2,20)",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
    }
    reset_season_entities_in_tx(&mut tx).await.unwrap();
    for table in ["war_wait", "war_members", "war_offers", "ceasefire_schedules", "ceasefire_cooldowns"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&mut *tx).await.unwrap();
        assert_eq!(count, 0);
    }
    tx.commit().await.unwrap();

    // factions のシーケンスがリセットされ id=1 から再発番されること
    let next_fid = sqlx::query("INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (2, 'F_new', 1, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap()
        .last_insert_rowid();
    assert_eq!(next_fid, 1);

    // 履歴テーブルのシーケンスは維持されていること
    let log_seq: i64 =
        sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'player_logs'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(log_seq, 1);
}

#[tokio::test]
async fn load_existing_board_only_returns_none_when_missing_and_detects_orphan_chunks() {
    let pool = init_memory_db().await.unwrap();

    // 未初期化シーズンは None を返し、DB へは何も書き込まないこと
    assert!(load_existing_board_only(&pool, 1).await.unwrap().is_none());
    let season_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM season_map_meta")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(season_rows, 0);

    // 盤面永続化後は Some を返し、パラメータも一致すること
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 40,
        continent_ratio_pct: 75,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 42,
    };
    let board = build_new_board_in_memory(&params).unwrap();
    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 1, &params, &board)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (loaded, loaded_params) = load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(loaded.width, 250);
    assert_eq!(loaded_params.seed, 42);

    // メタデータ不在でチャンクのみ残る孤立破損状態はエラーとして検出すること
    let now = now_rfc3339();
    sqlx::query("INSERT INTO chunks (season_id, chunk_id, data, updated_at) VALUES (2, 0, X'00', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    assert!(load_existing_board_only(&pool, 2).await.is_err());
}

#[tokio::test]
async fn painter_chunks_persist_sparse_delete_and_startup_reconcile() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut terrain = vec![1u8; 250 * 250];
    // (0,0) は海マスにしておく
    terrain[0] = 0;
    let mut board = Board::from_terrain(250, 250, &terrain);
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, created_at) VALUES (10, 'p10', 'h', 1, ?), (11, 'p11', 'h', 0, ?), (12, 'p12', 'h', 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 10, 5, 1, 1, ?), (2, 1, 'F2', 6, 12, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let idx_valid = board.idx(10, 10);
    board.cells[idx_valid].faction_id = 1;
    board.cells[idx_valid].color_id = 5;
    board.cells[idx_valid].layers = 1;
    board.cells[idx_valid].set_core(true);
    board.set_painter_in_place(10, 10, 10);
    // 勢力1の有効領土だが、脱退済み(11)・他勢力(12)・存在しないユーザー(999)の残留記録を仕込む
    for (x, y, painter) in [(11usize, 10usize, 11u32), (12, 10, 12), (13, 10, 999), (70, 10, 11)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = 1;
        board.set_painter_in_place(x, y, painter);
    }
    // 勢力2の有効領土に勢力2メンバー(12)の正常記録を仕込む（チャンク0内）
    let idx_f2 = board.idx(14, 10);
    board.cells[idx_f2].faction_id = 2;
    board.cells[idx_f2].color_id = 6;
    board.cells[idx_f2].layers = 1;
    board.cells[idx_f2].set_core(true);
    board.set_painter_in_place(14, 10, 12);
    // 海マス (0,0) と空き地 (20,20) に不正な残留記録を仕込む
    board.set_painter_in_place(0, 0, 10);
    board.set_painter_in_place(20, 20, 10);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // チャンク0とチャンク1のみ保存され、全0のチャンクは行が存在しないこと
    let row_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_painter_chunks WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row_count, 2);

    let (mut loaded, _) = load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(loaded.painter_at(10, 10), 10);
    assert_eq!(loaded.painter_at(11, 10), 11);
    assert_eq!(loaded.painter_at(12, 10), 12);
    assert_eq!(loaded.painter_at(13, 10), 999);
    assert_eq!(loaded.painter_at(14, 10), 12);
    assert_eq!(loaded.painter_at(70, 10), 11);
    assert_eq!(loaded.painter_at(0, 0), 10);
    assert_eq!(loaded.painter_at(20, 20), 10);
    assert_eq!(loaded.painter_at(80, 80), 0);

    // 起動時整合性修復で海マス・空き地・非所属ユーザーの記録が 0 に修復されること
    reconcile_board_and_db_on_startup(
        &pool,
        1,
        &mut loaded,
        &crate::state::ApConfig::default(),
    )
    .await
    .unwrap();
    assert_eq!(loaded.painter_at(10, 10), 10);
    assert_eq!(loaded.painter_at(14, 10), 12);
    assert_eq!(loaded.painter_at(11, 10), 0);
    assert_eq!(loaded.painter_at(12, 10), 0);
    assert_eq!(loaded.painter_at(13, 10), 0);
    assert_eq!(loaded.painter_at(70, 10), 0);
    assert_eq!(loaded.painter_at(0, 0), 0);
    assert_eq!(loaded.painter_at(20, 20), 0);

    // DB再読込でも修復結果が永続化されており、全0になったチャンク1が削除されていること
    let (reloaded, _) = load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(reloaded.painter_at(10, 10), 10);
    assert_eq!(reloaded.painter_at(14, 10), 12);
    assert_eq!(reloaded.painter_at(11, 10), 0);
    assert_eq!(reloaded.painter_at(70, 10), 0);
    let row_count_mid: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_painter_chunks WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row_count_mid, 1);

    // 全0チャンクを保存すると行が削除されること
    let zero_blob = vec![0u8; PAINTER_CHUNK_BYTE_LEN];
    save_painter_chunks_batch(&pool, 1, &[(0, zero_blob)])
        .await
        .unwrap();
    let row_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_painter_chunks WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row_count_after, 0);
}

#[test]
fn format_faction_extinction_summary_includes_attacker_when_known() {
    assert_eq!(
        format_faction_extinction_summary("滅亡国", Some("侵攻国"), "no_core"),
        "「滅亡国」滅亡（中核喪失・原因:「侵攻国」）"
    );
    assert_eq!(
        format_faction_extinction_summary("滅亡国", Some("侵攻国"), "no_territory"),
        "「滅亡国」滅亡（全領土喪失・原因:「侵攻国」）"
    );
    assert_eq!(
        format_faction_extinction_summary("滅亡国", None, "no_core"),
        "「滅亡国」滅亡（中核喪失）"
    );
    assert_eq!(
        format_faction_extinction_summary("滅亡国", None, "no_territory"),
        "「滅亡国」滅亡（全領土喪失）"
    );
    assert_eq!(
        format_faction_extinction_summary("空勢力", None, "empty_faction"),
        "「空勢力」解散（無人・無領土）"
    );
}

#[tokio::test]
async fn rectangular_1000x500_board_persists_and_reloads() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 1000,
        height: 500,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: Some(5),
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 777,
    };
    let mut board = build_new_board_in_memory(&params).unwrap();
    assert_eq!(board.width, 1000);
    assert_eq!(board.height, 500);
    assert_eq!(board.total_chunks, 200);

    // 右下隅付近のセルを塗って永続化し、復元後に一致することを検証
    let target_idx = board.idx(995, 495);
    board.cells[target_idx].terrain = 1;
    board.cells[target_idx].faction_id = 3;
    board.cells[target_idx].color_id = 9;
    board.cells[target_idx].layers = 2;

    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 1, &params, &board)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (reloaded, reloaded_params) = load_existing_board_only(&pool, 1)
        .await
        .unwrap()
        .expect("1000x500 盤面が復元されるべき");
    assert_eq!(reloaded.width, 1000);
    assert_eq!(reloaded.height, 500);
    assert_eq!(reloaded.total_chunks, 200);
    assert_eq!(reloaded_params.width, 1000);
    assert_eq!(reloaded_params.height, 500);
    let c = reloaded.cells[reloaded.idx(995, 495)];
    assert_eq!(c.faction_id, 3);
    assert_eq!(c.color_id, 9);
    assert_eq!(c.layers, 2);
}

#[tokio::test]
async fn sync_encirclement_diff_handles_bulk_increment_removals_additions_and_owner_changes() {
    use crate::board::CellEncirclement;
    use std::collections::HashMap;

    let pool = init_memory_db().await.unwrap();
    let mut prev = HashMap::new();
    prev.insert(1, CellEncirclement { owner_faction_id: 1, ticks: 2 });
    prev.insert(2, CellEncirclement { owner_faction_id: 1, ticks: 3 });
    prev.insert(3, CellEncirclement { owner_faction_id: 2, ticks: 4 });
    prev.insert(4, CellEncirclement { owner_faction_id: 2, ticks: u8::MAX });

    let mut tx = begin_immediate(&pool).await.unwrap();
    replace_encirclement_in_tx(&mut tx, 1, &prev).await.unwrap();
    tx.commit().await.unwrap();

    // 1: 通常 +1、2: 解除、3: 所有勢力変更で ticks=1、4: u8::MAX 飽和維持、5: 新規追加
    let mut next = HashMap::new();
    next.insert(1, CellEncirclement { owner_faction_id: 1, ticks: 3 });
    next.insert(3, CellEncirclement { owner_faction_id: 3, ticks: 1 });
    next.insert(4, CellEncirclement { owner_faction_id: 2, ticks: u8::MAX });
    next.insert(5, CellEncirclement { owner_faction_id: 4, ticks: 1 });

    let mut tx2 = begin_immediate(&pool).await.unwrap();
    sync_encirclement_diff_in_tx(&mut tx2, 1, &prepare_encirclement_diff(&prev, &next))
        .await
        .unwrap();
    tx2.commit().await.unwrap();

    let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT cell_idx, owner_faction_id, ticks FROM cell_encirclement WHERE season_id = 1 ORDER BY cell_idx ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, 1, 3),
            (3, 3, 1),
            (4, 2, i64::from(u8::MAX)),
            (5, 4, 1),
        ]
    );

    // 全空への遷移で全件削除されること
    let empty = HashMap::new();
    let mut tx3 = begin_immediate(&pool).await.unwrap();
    sync_encirclement_diff_in_tx(&mut tx3, 1, &prepare_encirclement_diff(&next, &empty))
        .await
        .unwrap();
    tx3.commit().await.unwrap();
    let remain: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remain, 0);
}

#[tokio::test]
async fn increment_war_captures_updates_expected_side() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 2, 5, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let (a_cap0, b_cap0): (i64, i64) = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 2 AND faction_b = 5",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((a_cap0, b_cap0), (0, 0));

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        // faction 2 (< 5) が 3マス奪取 -> faction_a_captures +3
        increment_war_captures_in_tx(&mut tx, 1, 2, 5, 3)
            .await
            .unwrap();
        // faction 5 (> 2) が 2マス奪取 -> faction_b_captures +2
        increment_war_captures_in_tx(&mut tx, 1, 5, 2, 2)
            .await
            .unwrap();
        // 非戦争ペア・0以下・同一勢力・0IDは無害にスキップされること
        increment_war_captures_in_tx(&mut tx, 1, 2, 9, 4)
            .await
            .unwrap();
        increment_war_captures_in_tx(&mut tx, 1, 2, 5, 0)
            .await
            .unwrap();
        increment_war_captures_in_tx(&mut tx, 1, 2, 2, 1)
            .await
            .unwrap();
        increment_war_captures_in_tx(&mut tx, 1, 0, 5, 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let (a_cap1, b_cap1): (i64, i64) = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 2 AND faction_b = 5",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((a_cap1, b_cap1), (3, 2));
}

#[tokio::test]
async fn persist_season_map_meta_island_and_lake_limits() {
    let pool = init_memory_db().await.unwrap();

    // 1. 島 5 個、湖 0 個の上限を保存して再読込
    let params_limited = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 40,
        continent_ratio_pct: 75,
        max_island_count: Some(5),
        max_lake_count: Some(0),
        max_lake_area_pct: 12,
        seed: 123,
    };
    let board = build_new_board_in_memory(&params_limited).unwrap();
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params_limited, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let loaded = load_map_meta(&pool, 1).await.unwrap().unwrap();
    assert_eq!(loaded, params_limited);

    // 2. None (制限なし) で上書き更新できること
    let params_unlimited = MapGenParams {
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        ..params_limited
    };
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params_unlimited, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let loaded_unlimited = load_map_meta(&pool, 1).await.unwrap().unwrap();
    assert_eq!(loaded_unlimited, params_unlimited);

    // 3. DB 上の不正な上限は読込時に拒否する
    for (islands, lakes) in [(-1, 0), (0, 0), (31, 0), (1, -1), (1, 31)] {
        sqlx::query("UPDATE season_map_meta SET max_island_count = ?, max_lake_count = ? WHERE season_id = 1")
            .bind(islands)
            .bind(lakes)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            load_map_meta(&pool, 1).await.is_err(),
            "島数上限 {islands}、湖数上限 {lakes} がエラーになりませんでした"
        );
    }
}

#[tokio::test]
async fn cell_encirclement_persists_and_cleans_up() {
    use crate::board::CellEncirclement;

    let pool = init_memory_db().await.unwrap();
    // 盤面と包囲状態を保存して復元できることを確認
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 40,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_ok = board.idx(10, 10);
    let idx_core = board.idx(11, 10);
    board.cells[idx_ok].faction_id = 2;
    board.cells[idx_core].faction_id = 2;
    board.cells[idx_core].set_core(true);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        let mut enc = std::collections::HashMap::new();
        enc.insert(
            idx_ok,
            CellEncirclement {
                owner_faction_id: 2,
                ticks: 3,
            },
        );
        // 中核セル・別勢力の不整合エントリは復元時に無視されること
        enc.insert(
            idx_core,
            CellEncirclement {
                owner_faction_id: 2,
                ticks: 2,
            },
        );
        enc.insert(
            board.idx(12, 10),
            CellEncirclement {
                owner_faction_id: 9,
                ticks: 4,
            },
        );
        replace_encirclement_in_tx(&mut tx, 1, &enc).await.unwrap();
        tx.commit().await.unwrap();
    }

    let (loaded, _) = load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(loaded.cell_encirclement.len(), 1);
    assert_eq!(
        loaded.cell_encirclement.get(&idx_ok),
        Some(&CellEncirclement {
            owner_faction_id: 2,
            ticks: 3
        })
    );

    // 盤面再生成時は同一シーズンの cell_encirclement がクリアされること
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);

    // 旧シーズンの cell_encirclement がクリーンアップされること
    sqlx::query("INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) VALUES (1, 100, 2, 3)")
        .execute(&pool)
        .await
        .unwrap();
    cleanup_old_data(&pool, 10).await;
    let after_cleanup: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_cleanup, 0);
}

#[tokio::test]
async fn painter_batch_preserves_last_write_and_sparse_deletes_across_batches() {
    let pool = init_memory_db().await.unwrap();
    let mut chunks: Vec<_> = (0..65).map(|id| (id, vec![1; PAINTER_CHUNK_BYTE_LEN])).collect();
    chunks.push((0, vec![0; PAINTER_CHUNK_BYTE_LEN]));
    chunks.push((64, vec![0; PAINTER_CHUNK_BYTE_LEN]));
    chunks.push((64, vec![2; PAINTER_CHUNK_BYTE_LEN]));
    save_painter_chunks_batch(&pool, 1, &chunks).await.unwrap();
    let ids: Vec<i64> = sqlx::query_scalar("SELECT chunk_id FROM cell_painter_chunks ORDER BY chunk_id")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(ids, (1..=64).collect::<Vec<_>>());
    let blob: Vec<u8> = sqlx::query_scalar("SELECT data FROM cell_painter_chunks WHERE chunk_id=64")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(blob, vec![2; PAINTER_CHUNK_BYTE_LEN]);
}

#[tokio::test]
async fn setting_and_board_type_mismatches_return_errors_instead_of_panicking() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();

    // 1. game_settings.value に非UTF-8 BLOB が混入してもパニックせず型エラーを返す
    sqlx::query("INSERT INTO game_settings (key, value, updated_at) VALUES ('corrupt_blob', X'FFFE', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let err = load_setting_strict(&pool, "corrupt_blob").await.unwrap_err();
    assert!(
        err.to_string().contains("error decoding column") || matches!(err, sqlx::Error::ColumnDecode { .. }),
        "予期せぬエラー形式: {err}"
    );

    // 2. season_map_meta の数値カラムに文字列が入っていてもパニックせず診断付きエラーを返す
    sqlx::query(
        "INSERT INTO season_map_meta (season_id, board_width, board_height, land_ratio_pct, continent_ratio_pct, seed, updated_at)
         VALUES (10, 'not-an-int', 100, 50, 80, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let meta_err = load_map_meta(&pool, 10).await.unwrap_err();
    assert!(meta_err.contains("board_width") || meta_err.contains("盤面幅の型が不正"), "{meta_err}");

    // 3. chunks.chunk_id / cell_painter_chunks.chunk_id / cell_encirclement の型異常でもパニックせずエラーを返す
    let size = 250usize;
    let params = MapGenParams {
        width: size,
        height: size,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let board = Board::from_terrain(size, size, &vec![1u8; size * size]);
    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 11, &params, &board).await.unwrap();
    tx.commit().await.unwrap();

    sqlx::query("UPDATE chunks SET chunk_id = 'bad-cid' WHERE season_id = 11 AND chunk_id = 0")
        .execute(&pool)
        .await
        .unwrap();
    let chunk_err = load_existing_board_only(&pool, 11).await.err().expect("エラーになること");
    assert!(chunk_err.contains("チャンクIDの型が不正"), "{chunk_err}");

    sqlx::query("UPDATE chunks SET chunk_id = 0 WHERE season_id = 11 AND chunk_id = 'bad-cid'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO cell_painter_chunks (season_id, chunk_id, data, updated_at) VALUES (11, 'bad-pcid', ?, ?)")
        .bind(vec![0u8; PAINTER_CHUNK_BYTE_LEN])
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let painter_err = load_existing_board_only(&pool, 11).await.err().expect("エラーになること");
    assert!(painter_err.contains("塗りプレイヤーチャンクIDの型が不正"), "{painter_err}");

    sqlx::query("DELETE FROM cell_painter_chunks WHERE season_id = 11")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) VALUES (11, 'bad-idx', 1, 1)")
        .execute(&pool)
        .await
        .unwrap();
    let enc_err = load_existing_board_only(&pool, 11).await.err().expect("エラーになること");
    assert!(enc_err.contains("cell_idx の型が不正"), "{enc_err}");
}

#[tokio::test]
async fn restore_rejects_land_cell_above_absolute_layer_limit_and_preserves_cells_above_lowered_config() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    let size = 250usize;
    let params = MapGenParams {
        width: size,
        height: size,
        land_ratio_pct: 50,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut board = Board::from_terrain(size, size, &vec![1u8; size * size]);

    // 勢力1を作成し、設定上限(10)を引き下げた後に残る正当な30層セル(7, 9)を保存する
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 12, 'F1', 1, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let idx_valid = board.idx(7, 9);
    board.cells[idx_valid].faction_id = 1;
    board.cells[idx_valid].color_id = 1;
    board.cells[idx_valid].layers = 30;
    board.cells[idx_valid].set_core(true);

    // 現在の設定上限は 10 層に引き下げられている状態
    let lowered_rules = crate::board::GameRulesConfig {
        max_layers: 10,
        ..Default::default()
    };
    save_setting(&pool, "game_rules", &serde_json::to_string(&lowered_rules).unwrap())
        .await
        .unwrap();

    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 12, &params, &board).await.unwrap();
    tx.commit().await.unwrap();

    // 1) 設定上限(10)だけを超えている正当な30層セルは復元・整合性修復後も維持される
    let (mut restored, _) = load_existing_board_only(&pool, 12)
        .await
        .unwrap()
        .expect("正当な30層セルは復元成功すべき");
    assert_eq!(restored.cells[idx_valid].layers, 30);
    reconcile_board_and_db_on_startup(&pool, 12, &mut restored, &crate::state::ApConfig::default())
        .await
        .unwrap();
    assert_eq!(
        restored.cells[idx_valid].layers, 30,
        "設定上限(10)を引き下げた結果残った30層セルは整合性修復で維持されるべき"
    );

    // 2) 保存形式(20,000B)は正しいが絶対上限100を超えた陸セル (12, 15, layers=101) を書き込む
    let idx_bad = restored.idx(12, 15);
    restored.cells[idx_bad].faction_id = 1;
    restored.cells[idx_bad].color_id = 1;
    restored.cells[idx_bad].layers = crate::board::MAX_LAYERS_LIMIT + 1;
    let bad_chunk = restored.extract_chunk_bytes(0);
    save_chunks_batch(&pool, 12, &[(0, bad_chunk)]).await.unwrap();

    let err = load_existing_board_only(&pool, 12)
        .await
        .err()
        .expect("絶対上限100を超えた陸セルは復元時に拒否されるべき");
    assert!(err.contains("(12, 15)"), "位置情報を含むべき: {err}");
    assert!(err.contains("100") && err.contains("101"), "上限と実値を含むべき: {err}");
}

#[tokio::test]
async fn development_chunks_sparse_save_and_reload() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(9);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(12, 14);
    board.cells[idx].faction_id = 1;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    board.set_development_in_place(12, 14, 42);

    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 20, &params, &board).await.unwrap();
    tx.commit().await.unwrap();

    // 疎保存のため非0チャンク1件のみ保存されている
    let row_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_development_chunks WHERE season_id = 20",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row_cnt, 1);

    let (restored, _) = load_existing_board_only(&pool, 20).await.unwrap().unwrap();
    assert_eq!(restored.development_at(12, 14), 42);
    assert_eq!(restored.development_at(60, 60), 0);

    // 0 クリアでチャンク行が削除される
    let mut tx2 = begin_immediate(&pool).await.unwrap();
    let cleared = vec![(0usize, vec![0u8; crate::board::DEV_CHUNK_BYTE_LEN])];
    save_development_chunks_in_tx(&mut tx2, 20, &cleared).await.unwrap();
    tx2.commit().await.unwrap();
    let row_cnt_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_development_chunks WHERE season_id = 20",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row_cnt_after, 0);
}

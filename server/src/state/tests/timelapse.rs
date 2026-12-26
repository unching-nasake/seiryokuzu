use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[tokio::test]
async fn save_timelapse_frame_guarded_prunes_excess_in_tx_keeping_initial_frame() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now().to_rfc3339();
    // tick=0 (KF id=1), GOP1: id=2 (KF), id=3..=4 (Delta -> kf=2), GOP2: id=5 (KF), id=6 (Delta -> kf=5)
    sqlx::query(
        r#"
        INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at)
        VALUES
            (1, 1, 0, 100, 100, X'1f8b', 0, NULL, ?),
            (2, 1, 1, 100, 100, X'1f8b', 0, NULL, ?),
            (3, 1, 2, 100, 100, X'1f8b', 1, 2, ?),
            (4, 1, 3, 100, 100, X'1f8b', 1, 2, ?),
            (5, 1, 4, 100, 100, X'1f8b', 0, NULL, ?),
            (6, 1, 5, 100, 100, X'1f8b', 1, 5, ?)
        "#,
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 上限5件（現在6件 → 1件超過）でトリムすると、tick=0 は保持され、GOP1 (id=2,3,4) が孤立デルタを残さず一括削除されること
    let mut tx = begin_immediate(&state.pool).await.unwrap();
    let deleted = super::super::tick_exec::prune_excess_timelapse_frames_in_tx(&mut tx, 1, 5, Some(5))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 3);

    let remaining_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_ids, vec![1, 5, 6]);
}

#[tokio::test]
async fn prune_excess_timelapse_frames_excludes_protected_deltas_from_cutoff() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query(
        "INSERT INTO timelapse_frames
         (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at)
         VALUES (1, 1, 0, 50, 50, X'01', 0, NULL, 't0'),
                (2, 1, 0, 50, 50, X'02', 0, NULL, 't1'),
                (3, 1, 0, 50, 50, X'03', 0, NULL, 't2'),
                (4, 1, 1, 50, 50, X'04', 1, 3, 't3')",
    ).execute(&pool).await.unwrap();
    let mut tx = begin_immediate(&pool).await.unwrap();
    let deleted = super::super::tick_exec::prune_excess_timelapse_frames_in_tx(
        &mut tx, 1, 3, Some(3),
    ).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 1);
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM timelapse_frames ORDER BY id")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(ids, [1, 3, 4]);
}

#[tokio::test]
async fn prune_excess_timelapse_frames_never_orphans_delta_when_many_tick_zero_exist() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now().to_rfc3339();
    // tick=0 (KF) が多数あり、末尾の id=4 に依存する delta (id=5) が 1 件だけある状態
    sqlx::query(
        r#"
        INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at)
        VALUES
            (1, 1, 0, 100, 100, X'1f8b', 0, NULL, ?),
            (2, 1, 0, 100, 100, X'1f8b', 0, NULL, ?),
            (3, 1, 0, 100, 100, X'1f8b', 0, NULL, ?),
            (4, 1, 0, 100, 100, X'1f8b', 0, NULL, ?),
            (5, 1, 1, 100, 100, X'1f8b', 1, 4, ?)
        "#,
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 上限 1 件（excess=4 > tick!=0 の件数 1）でも保護 GOP (id=4, 5) を孤立させず、未参照の id=1,2,3 のみ削除する
    let mut tx = begin_immediate(&state.pool).await.unwrap();
    let deleted = super::super::tick_exec::prune_excess_timelapse_frames_in_tx(&mut tx, 1, 1, Some(4))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 3);

    let remaining_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_ids, vec![4, 5]);
}

#[tokio::test]
async fn save_timelapse_frame_guarded_discards_older_capture_seq() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw = state.board.read().as_bytes_le().into_owned();

    let seq1 = state.next_timelapse_capture_seq();
    let seq2 = state.next_timelapse_capture_seq();
    assert!(seq1 < seq2);

    // 先に新しい seq2 (tick=2) が保存された後、遅延した古い seq1 (tick=1) は時系列逆転防止のため破棄される
    let saved = state
        .save_timelapse_frame_guarded_with_seq(1, 2, expected_gen, seq2, 50, 50, raw.clone(), &[])
        .await
        .unwrap();
    assert_eq!(saved, Some(2));
    let discarded = state
        .save_timelapse_frame_guarded_with_seq(1, 1, expected_gen, seq1, 50, 50, raw, &[])
        .await
        .unwrap();
    assert_eq!(discarded, None);

    let ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ticks, vec![2]);
}

#[tokio::test]
async fn save_timelapse_frame_guarded_encodes_deltas_and_periodic_keyframes() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);

    let interval = crate::timelapse::TIMELAPSE_KEYFRAME_INTERVAL;
    let mut expected_raws: Vec<Vec<u8>> = Vec::new();
    for step in 0..=(interval + 1) {
        {
            let mut b = state.board.write();
            let idx = step % (50 * 50);
            b.cells[idx].color_id = (step % 64) as u8;
            b.cells[idx].faction_id = ((step % 5) + 1) as u16;
            b.cells[idx].layers = 1;
        }
        let raw = state.board.read().as_bytes_le().into_owned();
        expected_raws.push(raw.clone());
        state
            .save_timelapse_frame_guarded(1, step as u32, expected_gen, 50, 50, raw, &[])
            .await
            .unwrap();
    }

    let rows = sqlx::query(
        "SELECT id, tick_number, encoding, keyframe_id, snapshot_gz FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), interval + 2);

    // tick 0 はキーフレーム
    let id0: i64 = rows[0].get("id");
    assert_eq!(rows[0].get::<i64, _>("encoding"), crate::timelapse::TIMELAPSE_ENCODING_FULL);
    assert_eq!(rows[0].get::<Option<i64>, _>("keyframe_id"), None);

    // tick 1..interval-1 は id0 を基準とした差分
    for r in &rows[1..interval] {
        assert_eq!(r.get::<i64, _>("encoding"), crate::timelapse::TIMELAPSE_ENCODING_DELTA);
        assert_eq!(r.get::<Option<i64>, _>("keyframe_id"), Some(id0));
    }

    // interval 番目のフレームは自動的に新しいキーフレームへ切替わり、次はそのキーフレーム基準の差分になる
    let kf2_id: i64 = rows[interval].get("id");
    assert_eq!(
        rows[interval].get::<i64, _>("encoding"),
        crate::timelapse::TIMELAPSE_ENCODING_FULL
    );
    assert_eq!(rows[interval].get::<Option<i64>, _>("keyframe_id"), None);
    assert_eq!(
        rows[interval + 1].get::<i64, _>("encoding"),
        crate::timelapse::TIMELAPSE_ENCODING_DELTA
    );
    assert_eq!(
        rows[interval + 1].get::<Option<i64>, _>("keyframe_id"),
        Some(kf2_id)
    );

    // サーバー再起動相当（キャッシュクリア）後の次フレームはキーフレームとして安全保存される
    *state.timelapse_write_lock.lock().await = None;
    let next_raw = expected_raws.last().unwrap().clone();
    state
        .save_timelapse_frame_guarded(1, (interval + 2) as u32, expected_gen, 50, 50, next_raw, &[])
        .await
        .unwrap();
    let last_enc: i64 = sqlx::query_scalar(
        "SELECT encoding FROM timelapse_frames WHERE season_id = 1 ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(last_enc, crate::timelapse::TIMELAPSE_ENCODING_FULL);
}

#[tokio::test]
async fn save_timelapse_frame_guarded_retries_on_transient_sqlite_busy() {
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_tl_retry_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("retry.db");

    // init_db でスキーマを作成して閉じた後、通常の待機設定で両接続を確立する
    crate::db::init_db(&db_path).await.unwrap().close().await;

    let normal_opts = SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(false)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .min_connections(1)
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(normal_opts.clone())
        .await
        .unwrap();

    let locker_pool = SqlitePoolOptions::new()
        .min_connections(1)
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(normal_opts)
        .await
        .unwrap();

    // 接続確立後に保存側の接続だけ短い busy_timeout に切り替え、SQLITE_BUSY 再試行だけを検証する
    sqlx::query("PRAGMA busy_timeout = 5")
        .execute(&pool)
        .await
        .unwrap();

    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw_bytes = state.board.read().as_bytes_le().into_owned();

    // 別接続で書き込みロックを保持し、保存処理が実際に SQLITE_BUSY で再試行に入ったことを観測してから解放する
    let locker_tx = begin_immediate(&locker_pool).await.unwrap();
    let state_ref = &state;
    let (wait_res, res) = tokio::join!(
        async move {
            let waited = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                state_ref.wait_for_timelapse_save_retries(1),
            )
            .await;
            // タイムアウト時もロックを解放してから失敗を報告し、保存側のハングを防ぐ
            locker_tx.commit().await.unwrap();
            waited
        },
        state.save_timelapse_frame_guarded(1, 1, expected_gen, 100, 100, raw_bytes, &[])
    );
    wait_res.expect("タイムラプス保存が SQLITE_BUSY で再試行に入る前にタイムアウトしました");
    res.unwrap();

    let retry_errors = state.timelapse_save_retry_errors.lock().clone();
    assert!(
        !retry_errors.is_empty(),
        "一時的な SQLITE_BUSY で少なくとも1回は再試行しているべきです"
    );
    assert!(
        retry_errors.iter().any(|err| {
            err.contains("database is locked")
                || err.contains("SQLITE_BUSY")
                || err.contains("code: 5")
        }),
        "再試行理由が SQLITE_BUSY であるべきです: {retry_errors:?}"
    );

    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_frames WHERE season_id = 1 AND tick_number = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cnt, 1);
    let total_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_frames WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(total_cnt, 1);

    state.pool.close().await;
    locker_pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn save_timelapse_frame_guarded_records_faction_name_changes_only_on_diff() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw = state.board.read().as_bytes_le().into_owned();

    // フレーム1: 初回記録
    state
        .save_timelapse_frame_guarded(
            1,
            1,
            expected_gen,
            50, 50,
            raw.clone(),
            &[(1, "織田家".to_string()), (2, "武田家".to_string())],
        )
        .await
        .unwrap();
    // フレーム2: 変化なし（追記されない）
    state
        .save_timelapse_frame_guarded(
            1,
            2,
            expected_gen,
            50, 50,
            raw.clone(),
            &[(1, "織田家".to_string()), (2, "武田家".to_string())],
        )
        .await
        .unwrap();
    // フレーム3: 勢力1のみ改名
    state
        .save_timelapse_frame_guarded(
            1,
            3,
            expected_gen,
            50, 50,
            raw,
            &[(1, "豊臣家".to_string()), (2, "武田家".to_string())],
        )
        .await
        .unwrap();

    let rows: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT faction_id, frame_id, name FROM timelapse_faction_names WHERE season_id = 1 ORDER BY faction_id ASC, frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, 1);
    assert_eq!(rows[0].2, "織田家");
    assert_eq!(rows[1].0, 1);
    assert_eq!(rows[1].2, "豊臣家");
    assert!(rows[1].1 > rows[0].1);
    assert_eq!(rows[2].0, 2);
    assert_eq!(rows[2].2, "武田家");
}

#[tokio::test]
async fn prune_excess_timelapse_frames_fallback_prunes_unreferenced_tick_zero_only() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    // tick_number=0 フレームを 4 件 (id 1..=4)、tick_number=1 のデルタ (id=5, keyframe_id=2) を 1 件作成
    // 計 5 件に対し max_frames = 2 (excess = 3)。tick_number != 0 は 1 件 (< excess) なので fallback 分岐に入る
    for (id, tick, kf_id) in [
        (1i64, 0i64, None::<i64>),
        (2, 0, None),
        (3, 0, None),
        (4, 0, None),
        (5, 1, Some(2)),
    ] {
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (?, 1, ?, 10, 10, X'00', 0, ?, ?)",
        )
        .bind(id)
        .bind(tick)
        .bind(kf_id)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    // protected_keyframe_id = Some(2) とすると、id=5 (keyframe_id=2) は保護され、
    // デルタから参照されている id=2 も保護されるため、未参照の tick_number=0 (id=1, 3, 4) から古い順に削除される
    let deleted = super::super::tick_exec::prune_excess_timelapse_frames_in_tx(&mut tx, 1, 2, Some(2))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert_eq!(deleted, 3);
    let remaining: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining,
        vec![2, 5],
        "デルタ参照中の tick_number=0 キーフレーム(2)と保護対象デルタ(5)は残るべきです"
    );
}

#[tokio::test]
async fn regenerate_map_commits_initial_frame_atomically_before_subsequent_capture() {
    let pool = init_memory_db().await.unwrap();
    let init_params = MapGenParams::default_with_seed(10);
    let board = Board::from_terrain(init_params.width, init_params.height, &vec![1u8; init_params.width * init_params.height]);
    let state = AppState::new(test_config(), pool, board, init_params, 1);
    let season_id = state.current_season_id();
    let old_gen = state.map_generation.load(Ordering::Acquire);
    let old_seq = state.next_timelapse_capture_seq();
    let old_raw = state.board.read().as_bytes_le().into_owned();

    // マップ再生成で初期フルフレーム (tick 0) が盤面初期化と同じTXで確定する
    let next_params = MapGenParams::default_with_seed(77);
    state.regenerate_map(next_params).await.unwrap();

    let after_regen: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT id, tick_number, encoding FROM timelapse_frames WHERE season_id = ? ORDER BY id ASC",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(after_regen.len(), 1);
    assert_eq!(after_regen[0].1, 0);
    assert_eq!(after_regen[0].2, crate::timelapse::TIMELAPSE_ENCODING_FULL);

    // 旧世代の遅延撮影が後から到着しても破棄され、初期フレームは壊れない
    let discarded = state
        .save_timelapse_frame_guarded_with_seq(
            season_id,
            1,
            old_gen,
            old_seq,
            50,
            50,
            old_raw,
            &[],
        )
        .await
        .unwrap();
    assert_eq!(discarded, None);

    // 後続の撮影 (tick 1) が直後に完了しても、初期盤面 (tick 0) が一度だけ残りその後に tick 1 が続く
    state.capture_timelapse_frame(1).await.unwrap();
    let frames: Vec<(i64, i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, tick_number, encoding, keyframe_id FROM timelapse_frames WHERE season_id = ? ORDER BY id ASC",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].1, 0);
    assert_eq!(frames[0].2, crate::timelapse::TIMELAPSE_ENCODING_FULL);
    assert_eq!(frames[1].1, 1);
    assert_eq!(frames[1].2, crate::timelapse::TIMELAPSE_ENCODING_DELTA);
    assert_eq!(frames[1].3, Some(frames[0].0));
}

#[tokio::test]
async fn pending_tick_capture_survives_out_of_order_later_capture_and_discards_stale_gen() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw = state.board.read().as_bytes_le().into_owned();
    let gz = crate::timelapse::compress_gzip_fast(&raw).unwrap();

    let seq1 = state.next_timelapse_capture_seq();
    let seq2 = state.next_timelapse_capture_seq();
    assert!(seq1 < seq2);

    // Tick 1 の未確定記録を timelapse_pending_captures に登録（Tick確定TXと同じ状態）
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, created_at)
        VALUES (1, ?, ?, 1, 50, 50, ?, '[]', '2026-12-16T00:00:00Z')
        "#,
    )
    .bind(expected_gen as i64)
    .bind(seq1 as i64)
    .bind(&gz)
    .execute(&state.pool)
    .await
    .unwrap();

    // 同じ盤面世代で後続撮影 (seq2, tick=2) が先に保存処理へ到達しても、seq1 (tick=1) が欠落せず順番通り両方残る
    let saved = state
        .save_timelapse_frame_guarded_with_seq(1, 2, expected_gen, seq2, 50, 50, raw.clone(), &[])
        .await
        .unwrap();
    assert_eq!(saved, Some(2));

    let ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ticks, vec![1, 2]);

    // 別世代 (old_gen) の未確定記録はドレイン時に破棄され timelapse_frames へ入らない
    let next_gen = state.map_generation.fetch_add(1, Ordering::AcqRel) + 1;
    let seq3 = state.next_timelapse_capture_seq();
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, created_at)
        VALUES (1, ?, ?, 3, 50, 50, ?, '[]', '2026-12-16T00:00:01Z')
        "#,
    )
    .bind(expected_gen as i64)
    .bind(seq3 as i64)
    .bind(&gz)
    .execute(&state.pool)
    .await
    .unwrap();
    assert_ne!(expected_gen, next_gen);

    let drained = state.drain_pending_timelapse_captures().await.unwrap();
    assert_eq!(drained, 0);
    let remaining_pending: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_pending_captures")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remaining_pending, 0);
    let ticks_after: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ticks_after, vec![1, 2]);
}

#[tokio::test]
async fn tick_notification_is_atomic_and_survives_reopen_without_replaying_push() {
    let path = std::env::temp_dir().join(format!("tick-notice-{}.db", rand::random::<u64>()));
    let pool = crate::db::init_db(&path).await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let state = AppState::new(test_config(), pool, Board::from_terrain(50, 50, &[1; 2500]), params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.init_vapid_keys().await.unwrap();
    let mut pushes = state.take_push_receiver().unwrap();
    let now = Utc::now();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (1,'member','h',0,1,?)")
        .bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at)
                 VALUES (1,1,'旧勢力',5,1,10,1,?)")
        .bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id,user_id,joined_at) VALUES (1,1,?)")
        .bind(now.to_rfc3339()).execute(&state.pool).await.unwrap();
    sqlx::query("CREATE TRIGGER fail_notice BEFORE INSERT ON user_notifications BEGIN SELECT RAISE(ABORT,'failed'); END")
        .execute(&state.pool).await.unwrap();
    let run = || state.execute_manual_tick_with_clock_and_op_id(|| now, Some("notice".into()));
    assert!(run().await.unwrap_err().contains("通知履歴"));
    assert_eq!(*state.manual_tick_offset.read(), 0);
    assert!(pushes.try_recv().is_err());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM faction_members")
        .fetch_one(&state.pool).await.unwrap(), 1);
    sqlx::query("DROP TRIGGER fail_notice").execute(&state.pool).await.unwrap();
    let summary = run().await.unwrap();
    assert_eq!(summary.newly_extinct_factions, [1]);
    assert_eq!(run().await.unwrap(), summary);
    let job = pushes.try_recv().unwrap();
    assert_eq!(job.user_ids, [1]);
    assert_eq!(job.generation.expected, state.map_generation.load(Ordering::Acquire));
    assert!(pushes.try_recv().is_err());
    state.pool.close().await;
    drop(state);

    let reopened = crate::db::init_db(&path).await.unwrap();
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT user_id,title,message FROM user_notifications WHERE season_id=1",
    ).fetch_all(&reopened).await.unwrap();
    assert_eq!(rows, [(1, "自勢力滅亡".into(), job.payload.body)]);
    assert!(rows[0].2.contains("旧勢力"));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&reopened).await.unwrap(), 1);
    reopened.close().await;
    remove_test_db(&path).await;
}

#[tokio::test]
async fn timelapse_preserves_frame_render_rules_and_faction_color_history_across_changes() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw = state.board.read().as_bytes_le().into_owned();

    // 変更前: max_layers=10, assimilation_required_ticks=10, 勢力1の色=3
    let seq1 = state.next_timelapse_capture_seq();
    state
        .save_timelapse_frame_guarded_with_metadata(
            1,
            1,
            expected_gen,
            seq1,
            50,
            50,
            raw.clone(),
            &[(1, "織田家".to_string())],
            &[(1, 3)],
            10,
            10,
        )
        .await
        .unwrap();

    // 変更後: max_layers=30, assimilation_required_ticks=20, 勢力1の色=12
    let seq2 = state.next_timelapse_capture_seq();
    state
        .save_timelapse_frame_guarded_with_metadata(
            1,
            2,
            expected_gen,
            seq2,
            50,
            50,
            raw,
            &[(1, "織田家".to_string())],
            &[(1, 12)],
            30,
            20,
        )
        .await
        .unwrap();

    let frame_rules: Vec<(i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT tick_number, max_layers, assimilation_required_ticks FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(frame_rules, vec![(1, Some(10), Some(10)), (2, Some(30), Some(20))]);

    let color_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT frame_id, color_id FROM timelapse_faction_colors WHERE season_id = 1 AND faction_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(color_rows.len(), 2);
    assert_eq!(color_rows[0].1, 3);
    assert_eq!(color_rows[1].1, 12);
    assert!(color_rows[1].0 > color_rows[0].0);
}

#[tokio::test]
async fn timelapse_content_hash_differs_for_same_id_and_dimensions_with_different_content() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let raw_a = vec![1u8; 50 * 50 * 8];
    let mut raw_b = raw_a.clone();
    raw_b[123] = 7;

    let gz_a = crate::timelapse::compress_gzip_fast(&raw_a).unwrap();
    let gz_b = crate::timelapse::compress_gzip_fast(&raw_b).unwrap();
    let hash_a = super::super::tick_exec::compute_timelapse_content_hash(50, 50, &raw_a);
    let hash_b = super::super::tick_exec::compute_timelapse_content_hash(50, 50, &raw_b);
    let hash_dims = super::super::tick_exec::compute_timelapse_content_hash(25, 100, &raw_a);
    assert!(super::super::tick_exec::is_strong_timelapse_content_hash(&hash_a));
    assert_ne!(hash_a, hash_b);
    // 同じバイト列でも寸法が異なれば別の識別子になる
    assert_ne!(hash_a, hash_dims);

    // 同じ id・同じ寸法・同じ created_at でも内容だけ異なるDB復元後相当で別ハッシュが返る
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, content_hash, created_at) VALUES (1, 1, 0, 50, 50, ?, 0, NULL, ?, '2026-12-16T00:00:00Z')",
    )
    .bind(&gz_a)
    .bind(&hash_a)
    .execute(&state.pool)
    .await
    .unwrap();
    let saved_a: String = sqlx::query_scalar("SELECT content_hash FROM timelapse_frames WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    sqlx::query("UPDATE timelapse_frames SET snapshot_gz = ?, content_hash = ? WHERE id = 1")
        .bind(&gz_b)
        .bind(&hash_b)
        .execute(&state.pool)
        .await
        .unwrap();
    let saved_b: String = sqlx::query_scalar("SELECT content_hash FROM timelapse_frames WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_ne!(saved_a, saved_b);
}

#[tokio::test]
async fn season_rollover_drains_old_pending_captures_before_archiving_and_preserves_on_transient_failure() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(params.width, params.height, &vec![1u8; params.width * params.height]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    // 現在時刻より過去のサイクルにいる状態にして check_season_rollover を発火可能にする
    let current_cycle = crate::season::compute_cycle_id(Utc::now(), state.current_schedule());
    state.season_cycle_id.store(current_cycle - 1, Ordering::Release);

    let expected_gen = state.map_generation.load(Ordering::Acquire);
    let raw = state.board.read().as_bytes_le().into_owned();
    let gz = crate::timelapse::compress_gzip_fast(&raw).unwrap();

    // 旧シーズン (season_id=1) に未確定撮影が 2 件 (tick=1, tick=2) 残っている状態を作る
    for (seq, tick) in [(1i64, 1i64), (2i64, 2i64)] {
        sqlx::query(
            r#"
            INSERT INTO timelapse_pending_captures
                (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
            VALUES (1, ?, ?, ?, ?, ?, ?, '[]', '[]', 10, 10, '2026-12-16T00:00:00Z')
            "#,
        )
        .bind(expected_gen as i64)
        .bind(seq)
        .bind(tick)
        .bind(params.width as i64)
        .bind(params.height as i64)
        .bind(&gz)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 一時的な DB 書込失敗時は切替を中断し、旧シーズンの未確定撮影を消さない
    sqlx::query(
        "CREATE TRIGGER fail_tl_insert_once BEFORE INSERT ON timelapse_frames BEGIN SELECT RAISE(ABORT, 'transient db failure'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(state.check_season_rollover().await.is_err());
    let pending_after_fail: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pending_after_fail, 2);

    // 障害解消後の再実行で、旧シーズンの未確定撮影が順序どおり確定されてからアーカイブされる
    sqlx::query("DROP TRIGGER fail_tl_insert_once")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(state.check_season_rollover().await.unwrap(), true);

    let archived: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_archives WHERE season_id = 1 AND retained = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(archived, 1);

    let old_ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(old_ticks, vec![1, 2]);
}

#[tokio::test]
async fn season_rollover_during_startup_recovery_pending_preserves_and_commits_old_process_captures() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(params.width, params.height, &vec![1u8; params.width * params.height]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let current_cycle = crate::season::compute_cycle_id(Utc::now(), state.current_schedule());
    state.season_cycle_id.store(current_cycle - 1, Ordering::Release);

    let raw = state.board.read().as_bytes_le().into_owned();
    let gz = crate::timelapse::compress_gzip_fast(&raw).unwrap();

    // 前プロセスの同一盤面（map_generation=42 != 現プロセスの0）の未確定撮影が2件残っている
    for (seq, tick) in [(10i64, 10i64), (11i64, 11i64)] {
        sqlx::query(
            r#"
            INSERT INTO timelapse_pending_captures
                (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
            VALUES (1, 42, ?, ?, ?, ?, ?, '[]', '[]', 10, 10, '2026-12-16T00:00:00Z')
            "#,
        )
        .bind(seq)
        .bind(tick)
        .bind(params.width as i64)
        .bind(params.height as i64)
        .bind(&gz)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 起動時復旧が一時的なDB障害で失敗し、復旧待ち状態になる
    sqlx::query(
        "CREATE TRIGGER fail_tl_rollover_startup BEFORE INSERT ON timelapse_frames BEGIN SELECT RAISE(ABORT, 'transient db failure'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(state.recover_pending_timelapse_captures_on_startup().await.is_err());

    // 復旧不能な間はシーズン切替も保留され、旧記録を誤削除しない
    assert!(state.check_season_rollover().await.is_err());
    assert_eq!(state.current_season_id(), 1);
    let pending_after_fail: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pending_after_fail, 2);

    // DB回復後のシーズン切替で、旧記録を順序どおり一度だけ確定してからアーカイブする
    sqlx::query("DROP TRIGGER fail_tl_rollover_startup")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(state.check_season_rollover().await.unwrap(), true);
    assert_eq!(state.current_season_id(), 2);

    let archived: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_archives WHERE season_id = 1 AND retained = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(archived, 1);

    let old_ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(old_ticks, vec![10, 11]);
}

#[tokio::test]
async fn startup_recovery_advances_capture_seq_so_post_restart_captures_delta_and_colors_persist() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 再起動直後を模擬: timelapse_capture_seq=0 の状態で、旧プロセスの capture_seq=10 の未確定撮影が残っている
    assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 0);
    let raw_10 = vec![1u8; 50 * 50 * 8];
    let gz_10 = crate::timelapse::compress_gzip_fast(&raw_10).unwrap();
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
        VALUES (1, 0, 10, 10, 50, 50, ?, '[[1,"Alpha"]]', '[[1,2]]', 10, 10, '2026-12-16T00:00:00Z')
        "#,
    )
    .bind(&gz_10)
    .execute(&state.pool)
    .await
    .unwrap();

    let recovered = state.recover_pending_timelapse_captures_on_startup().await.unwrap();
    assert_eq!(recovered, 1);
    assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 10);

    // 再起動直後の手動・定期撮影（連番が 11 に進み、破棄されずに差分圧縮＋勢力色履歴追記される）
    let mut raw_11 = raw_10.clone();
    raw_11[0] = 7;
    let next_seq = state.next_timelapse_capture_seq();
    assert_eq!(next_seq, 11);
    let saved_tick = state
        .save_timelapse_frame_guarded_with_metadata(
            1,
            11,
            state.map_generation.load(Ordering::Acquire),
            next_seq,
            50,
            50,
            raw_11.clone(),
            &[(1, "Alpha".to_string())],
            &[(1, 5)], // 色が 2 -> 5 に変化
            10,
            10,
        )
        .await
        .unwrap();
    assert_eq!(saved_tick, Some(11));

    let rows: Vec<(i64, i64, i64, Option<i64>, Vec<u8>)> = sqlx::query_as(
        "SELECT id, tick_number, encoding, keyframe_id, snapshot_gz FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, 10);
    assert_eq!(rows[0].2, crate::timelapse::TIMELAPSE_ENCODING_FULL);
    assert_eq!(rows[1].1, 11);
    assert_eq!(rows[1].2, crate::timelapse::TIMELAPSE_ENCODING_DELTA);
    assert_eq!(rows[1].3, Some(rows[0].0));

    // 差分フレームがキーフレームから正確に復元できる
    let reconstructed = crate::timelapse::reconstruct_frame_raw_from_chain(
        50,
        50,
        &rows[0].4,
        &[rows[1].4.clone()],
    )
    .unwrap();
    assert_eq!(reconstructed, raw_11);

    // 勢力色履歴が復元フレーム(color=2)と再起動後フレーム(color=5)の両方を保持している
    let color_history: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT frame_id, color_id FROM timelapse_faction_colors WHERE season_id = 1 AND faction_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(color_history, vec![(rows[0].0, 2), (rows[1].0, 5)]);
}

#[tokio::test]
async fn corrupt_pending_timelapse_is_quarantined_and_subsequent_frame_resumes_from_full_keyframe() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let raw_ok_1 = vec![1u8; 50 * 50 * 8];
    let mut raw_ok_3 = raw_ok_1.clone();
    raw_ok_3[0] = 9;
    let gz_ok_1 = crate::timelapse::compress_gzip_fast(&raw_ok_1).unwrap();
    let gz_ok_3 = crate::timelapse::compress_gzip_fast(&raw_ok_3).unwrap();
    let gz_wrong_len = crate::timelapse::compress_gzip_fast(&[1u8; 16]).unwrap();

    // seq=1: 正常、seq=2: 破損gzip、seq=3: 展開長不一致、seq=4: 寸法上限超過、seq=5: 正常
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
        VALUES
            (1, 0, 1, 1, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:00:00Z'),
            (1, 0, 2, 2, 50, 50, X'deadbeef', '[]', '[]', 10, 10, '2026-12-16T00:01:00Z'),
            (1, 0, 3, 3, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:02:00Z'),
            (1, 0, 4, 4, 1, 3000, ?, '[]', '[]', 10, 10, '2026-12-16T00:03:00Z'),
            (1, 0, 5, 5, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:04:00Z')
        "#,
    )
    .bind(&gz_ok_1)
    .bind(&gz_wrong_len)
    .bind(&gz_ok_1)
    .bind(&gz_ok_3)
    .execute(&state.pool)
    .await
    .unwrap();

    let committed = state.drain_pending_timelapse_captures().await.unwrap();
    assert_eq!(committed, 2);

    // 破損行は隔離削除され、キューが空になっている
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);

    // seq=1 と seq=5 の両方が全量キーフレーム (encoding=0) として確定されている
    let rows: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT tick_number, encoding, keyframe_id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, crate::timelapse::TIMELAPSE_ENCODING_FULL, None),
            (5, crate::timelapse::TIMELAPSE_ENCODING_FULL, None),
        ]
    );

    // 一時的な DB エラーは恒久破損と区別され、未確定行を残したまま Err を返す
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
        VALUES (1, 0, 6, 6, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:05:00Z')
        "#,
    )
    .bind(&gz_ok_3)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_pending_commit_once BEFORE INSERT ON timelapse_frames BEGIN SELECT RAISE(ABORT, 'transient'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(state.drain_pending_timelapse_captures().await.is_err());
    let still_pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(still_pending, 1);
}

#[tokio::test]
async fn startup_recovery_failure_preserves_same_board_pending_captures_and_drops_regenerated_ones() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 前プロセスの同一盤面（map_generation = 42）の未確定撮影が2件残っている
    let raw_1 = vec![1u8; 50 * 50 * 8];
    let mut raw_2 = raw_1.clone();
    raw_2[0] = 5;
    let gz_1 = crate::timelapse::compress_gzip_fast(&raw_1).unwrap();
    let gz_2 = crate::timelapse::compress_gzip_fast(&raw_2).unwrap();
    for (seq, tick, gz) in [(10, 10, &gz_1), (11, 11, &gz_2)] {
        sqlx::query(
            r#"
            INSERT INTO timelapse_pending_captures
                (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
            VALUES (1, 42, ?, ?, 50, 50, ?, '[[1,"Alpha"]]', '[[1,2]]', 10, 10, '2026-12-16T00:00:00Z')
            "#,
        )
        .bind(seq)
        .bind(tick)
        .bind(gz)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 起動時復旧が一時的なDB書き込みエラーで失敗する
    sqlx::query(
        "CREATE TRIGGER fail_tl_startup BEFORE INSERT ON timelapse_frames BEGIN SELECT RAISE(ABORT, 'transient_startup'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(state.recover_pending_timelapse_captures_on_startup().await.is_err());

    // 通常撮影側が走っても、一時エラー中は同じ盤面の未確定フレームを旧世代として削除しない
    let seq_12 = state.next_timelapse_capture_seq();
    let mut raw_3 = raw_2.clone();
    raw_3[1] = 7;
    assert!(
        state
            .save_timelapse_frame_guarded_with_metadata(
                1,
                12,
                state.map_generation.load(Ordering::Acquire),
                seq_12,
                50,
                50,
                raw_3.clone(),
                &[(1, "Alpha".to_string())],
                &[(1, 2)],
                10,
                10,
            )
            .await
            .is_err()
    );
    let pending_before_recover: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pending_before_recover, 2);

    // DB回復後に通常撮影を行うと、先行分(10, 11)が順番どおり一度だけ保存され、続いて12も保存される
    sqlx::query("DROP TRIGGER fail_tl_startup")
        .execute(&state.pool)
        .await
        .unwrap();
    let saved = state
        .save_timelapse_frame_guarded_with_metadata(
            1,
            12,
            state.map_generation.load(Ordering::Acquire),
            seq_12,
            50,
            50,
            raw_3,
            &[(1, "Alpha".to_string())],
            &[(1, 2)],
            10,
            10,
        )
        .await
        .unwrap();
    assert_eq!(saved, Some(12));

    let ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ticks, vec![10, 11, 12]);

    // 再度の drain でも重複保存されない
    assert_eq!(state.drain_pending_timelapse_captures().await.unwrap(), 0);

    // 本当の旧盤面分（マップ再生成後の別世代）は削除され復活しない
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    state
        .startup_timelapse_recovery_pending
        .store(false, Ordering::Release);
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
        VALUES (1, 0, 99, 99, 50, 50, ?, '[[1,"Alpha"]]', '[[1,2]]', 10, 10, '2026-12-16T00:00:00Z')
        "#,
    )
    .bind(&gz_1)
    .execute(&state.pool)
    .await
    .unwrap();
    assert_eq!(state.drain_pending_timelapse_captures().await.unwrap(), 0);
    let old_gen_remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_pending_captures WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(old_gen_remaining, 0);
}

#[tokio::test]
async fn startup_recovery_syncs_capture_seq_after_both_max_seq_and_queue_fail_for_manual_and_tick() {
    // 1. 手動撮影経路: 起動時に最大連番とキュー取得が両方失敗した後でも、旧10・11番 -> 新12番の順で保存される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let state = AppState::new(test_config(), pool, board, params, 1);

        let raw_10 = state.board.read().as_bytes_le().into_owned();
        let gz_10 = crate::timelapse::compress_gzip_fast(&raw_10).unwrap();
        for (seq, tick) in [(10i64, 10i64), (11i64, 11i64)] {
            sqlx::query(
                r#"
                INSERT INTO timelapse_pending_captures
                    (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
                VALUES (1, 42, ?, ?, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:00:00Z')
                "#,
            )
            .bind(seq)
            .bind(tick)
            .bind(&gz_10)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        // テーブルを一時リネームして最大連番とキュー取得の両方を失敗させる
        sqlx::query("ALTER TABLE timelapse_pending_captures RENAME TO timelapse_pending_captures_bak")
            .execute(&state.pool)
            .await
            .unwrap();
        assert!(state.recover_pending_timelapse_captures_on_startup().await.is_err());
        assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 0);

        // DB回復後に手動撮影を実行すると、新規採番前に11まで引き上げられ 10 -> 11 -> 12 の順で確定される
        sqlx::query("ALTER TABLE timelapse_pending_captures_bak RENAME TO timelapse_pending_captures")
            .execute(&state.pool)
            .await
            .unwrap();
        state.capture_timelapse_frame(12).await.unwrap();

        let ticks: Vec<i64> = sqlx::query_scalar(
            "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(ticks, vec![10, 11, 12]);
        assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 12);
    }

    // 2. 通常Tick経路: 同様に起動時失敗後、DB回復後の通常Tickで 旧10・11番 -> 新12番の順で保存される
    {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);

        let raw_10 = state.board.read().as_bytes_le().into_owned();
        let gz_10 = crate::timelapse::compress_gzip_fast(&raw_10).unwrap();
        for (seq, tick) in [(10i64, 10i64), (11i64, 11i64)] {
            sqlx::query(
                r#"
                INSERT INTO timelapse_pending_captures
                    (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
                VALUES (1, 42, ?, ?, 50, 50, ?, '[]', '[]', 10, 10, '2026-12-16T00:00:00Z')
                "#,
            )
            .bind(seq)
            .bind(tick)
            .bind(&gz_10)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        sqlx::query("ALTER TABLE timelapse_pending_captures RENAME TO timelapse_pending_captures_bak")
            .execute(&state.pool)
            .await
            .unwrap();
        assert!(state.recover_pending_timelapse_captures_on_startup().await.is_err());
        assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 0);

        sqlx::query("ALTER TABLE timelapse_pending_captures_bak RENAME TO timelapse_pending_captures")
            .execute(&state.pool)
            .await
            .unwrap();
        *state.tick_catchup_min_minute.write() = Some(i64::MAX);
        let summary = state.execute_manual_tick_with_clock(Utc::now).await.unwrap();

        let ticks: Vec<i64> = sqlx::query_scalar(
            "SELECT tick_number FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(ticks, vec![10, 11, summary.tick_number as i64]);
        assert_eq!(state.timelapse_capture_seq.load(Ordering::Acquire), 12);
    }
}

#[tokio::test]
async fn capture_timelapse_records_alliance_history_only_on_change() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // フレーム1: 同盟なし（初期値 [] のため追記不要）
    state.capture_timelapse_frame(1).await.unwrap();
    let count_after_empty: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_alliances WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(count_after_empty, 0);

    // 復旧で滅亡した旧盟主の席が初回 Tick まで残る。
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,is_extinct) VALUES
        (5,1,'X',5,5,'x',1),(10,1,'A',1,1,'x',0),(20,1,'B',2,2,'x',0)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '北盟', 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated) VALUES (1, 1, 5, 1), (1, 1, 10, 0), (1, 1, 20, 0)")
        .execute(&state.pool)
        .await
        .unwrap();

    // フレーム2: 変化あり -> 記録される
    state.capture_timelapse_frame(2).await.unwrap();
    // フレーム3: 変化なし -> 重複記録しない
    state.capture_timelapse_frame(3).await.unwrap();

    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT frame_id, alliances_json FROM timelapse_alliances WHERE season_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let parsed: Vec<crate::state::TimelapseAllianceSnapshot> =
        serde_json::from_str(&rows[0].1).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "北盟");
    assert_eq!(parsed[0].color_id, 3);
    assert_eq!(parsed[0].members, vec![10, 20]);

    // 同盟解散
    sqlx::query("DELETE FROM alliance_members WHERE alliance_id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliances WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    // フレーム4: 空配列への変化も記録される
    state.capture_timelapse_frame(4).await.unwrap();
    let rows_after: Vec<(i64, String)> = sqlx::query_as(
        "SELECT frame_id, alliances_json FROM timelapse_alliances WHERE season_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows_after.len(), 2);
    assert_eq!(rows_after[1].1, "[]");
}

#[tokio::test]
async fn diplomacy_snapshot_deduplicates_across_ticks_with_active_truce() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 2勢力と不可侵条約（残り5 Tick）を作成
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (1, 1, 2, 5, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // Tick 10 (expires_tick = 15) と Tick 11 (remaining_ticks=4 -> expires_tick = 15) で撮影
    state.capture_timelapse_frame(10).await.unwrap();
    sqlx::query("UPDATE diplomacy_truces SET remaining_ticks = 4 WHERE season_id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.capture_timelapse_frame(11).await.unwrap();

    let snap_count_after_truce: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_diplomacy_snapshots WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        snap_count_after_truce, 1,
        "expires_tick が同じ不可侵期間中は重複スナップショットを保存しない"
    );

    // 戦争追加・戦績変化で新スナップショットが保存される
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, started_at)
         VALUES (1, 1, 2, 1, 0, 0, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.capture_timelapse_frame(12).await.unwrap();
    sqlx::query("UPDATE diplomacy_wars SET faction_a_captures = 3 WHERE season_id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.capture_timelapse_frame(13).await.unwrap();

    let snaps: Vec<(i64, String)> = sqlx::query_as(
        "SELECT frame_id, state_json FROM timelapse_diplomacy_snapshots WHERE season_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(snaps.len(), 3);
    assert!(snaps[0].1.contains("\"expires_tick\":15"));
    assert!(snaps[2].1.contains("\"a_captures\":3"));
}

#[tokio::test]
async fn prune_carries_forward_diplomacy_snapshot_and_prunes_gap_events() {
    let pool = init_memory_db().await.unwrap();
    let gz = crate::timelapse::compress_gzip_fast(&vec![0u8; 4 * 4 * 8]).unwrap();

    // イベント 1..=5 を登録
    for i in 1..=5_i64 {
        sqlx::query(
            "INSERT INTO timelapse_events (id, season_id, tick_number, kind, payload_json, created_at)
             VALUES (?, 1, ?, 'war_declared', '{}', '2026')",
        )
        .bind(i)
        .bind(i)
        .execute(&pool)
        .await
        .unwrap();
    }

    // フレーム 1 (tick 0, ev=1), 2 (tick 1, ev=2), 3 (tick 2, ev=3), 4 (tick 3, ev=4), 5 (tick 4, ev=5)
    for (id, tick, ev) in [(1, 0, 1), (2, 1, 2), (3, 2, 3), (4, 3, 4), (5, 4, 5)] {
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, last_event_id, created_at)
             VALUES (?, 1, ?, 4, 4, ?, 0, ?, '2026')",
        )
        .bind(id)
        .bind(tick)
        .bind(&gz)
        .bind(ev)
        .execute(&pool)
        .await
        .unwrap();
    }

    // スナップショットを frame 1 (初期), frame 2 (開戦), frame 3 (戦績更新) に配置（frame 4, 5 は変化なしで未配置）
    for (fid, json) in [
        (1_i64, r#"{"wars":[]}"#),
        (2_i64, r#"{"wars":[{"a":1,"b":2,"a_captures":0,"b_captures":0}]}"#),
        (3_i64, r#"{"wars":[{"a":1,"b":2,"a_captures":5,"b_captures":1}]}"#),
    ] {
        sqlx::query(
            "INSERT INTO timelapse_diplomacy_snapshots (season_id, frame_id, state_json) VALUES (1, ?, ?)",
        )
        .bind(fid)
        .bind(json)
        .execute(&pool)
        .await
        .unwrap();
    }

    // 上限 3 フレームへ prune -> tick 0 (id=1) は保護され、id=2, 3 が削除されて [1, 4, 5] が残る
    let mut tx = begin_immediate(&pool).await.unwrap();
    let deleted = crate::state::tick_exec::prune_excess_timelapse_frames_in_tx(
        &mut tx,
        1,
        3,
        Some(5),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 2);

    let remaining_frames: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_frames, vec![1, 4, 5]);

    // frame 3 の最新スナップショットが frame 4 へ引き継がれ、frame 2, 3 の孤立スナップショットは削除される
    let snaps: Vec<(i64, String)> = sqlx::query_as(
        "SELECT frame_id, state_json FROM timelapse_diplomacy_snapshots WHERE season_id = 1 ORDER BY frame_id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        snaps,
        vec![
            (1, r#"{"wars":[]}"#.to_string()),
            (4, r#"{"wars":[{"a":1,"b":2,"a_captures":5,"b_captures":1}]}"#.to_string()),
        ]
    );

    // 削除されたフレーム 2, 3 の区間イベント (id=2, 3) は削除され、id=1, 4, 5 が残る
    let remaining_events: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_events WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_events, vec![1, 4, 5]);
}

#[tokio::test]
async fn timelapse_events_record_same_tick_war_declare_and_ceasefire_with_final_captures() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'Alpha', 1, 1, '2026'), (2, 1, 'Beta', 2, 2, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 初期フレーム撮影 (Tick 1)
    state.capture_timelapse_frame(1).await.unwrap();

    // 同一 Tick 内で開戦 → 戦績更新 → 停戦予約発効まで完了させる
    {
        let mut tx = begin_immediate(&state.pool).await.unwrap();
        let _war_id = crate::db::wars::declare(&mut *tx, 1, 1, 2, "2026-01-01T00:00:00Z")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE diplomacy_wars SET faction_a_captures = 7, faction_b_captures = 3
             WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick)
             VALUES (1, 0, 1, 2, 0)",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        let _ = crate::db::ceasefires::advance(&mut tx, 1, crate::board::GameRulesConfig::default())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // 次のフレーム撮影 (Tick 2)
    state.capture_timelapse_frame(2).await.unwrap();

    let (_snaps, events) = {
        let mut conn = state.pool.acquire().await.unwrap();
        crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut conn, 1)
            .await
            .unwrap()
    };
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "war_declared");
    assert_eq!(events[0].faction_a, Some(1));
    assert_eq!(events[0].faction_b, Some(2));

    assert_eq!(events[1].kind, "war_ended");
    assert_eq!(events[1].payload["a_captures"], 7);
    assert_eq!(events[1].payload["b_captures"], 3);
    assert_eq!(events[1].payload["reason"], "ceasefire");

    // フレーム 1 の last_event_id は 0、フレーム 2 の last_event_id は events[1].id になっていること
    let frame_bounds: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT last_event_id FROM timelapse_frames WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(frame_bounds, vec![Some(0), Some(events[1].id)]);
}

#[tokio::test]
async fn timelapse_events_record_explicit_tick_and_extinction_alliance_events() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'SoloAlly', 1, 1, '2026'), (2, 1, 'Enemy', 2, 2, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '星屑同盟', 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 10, 1)")
        .execute(&state.pool)
        .await
        .unwrap();

    // まだフレームが 0 件でも、明示 Tick 7 で開戦 → Tick 9 で滅亡すると正確な Tick と同盟離脱/解散が記録される
    {
        let mut tx = begin_immediate(&state.pool).await.unwrap();
        let _ = crate::db::wars::declare_at_tick(&mut *tx, 1, 2, 1, "2026-01-01T00:00:00Z", 7)
            .await
            .unwrap();
        crate::db::dissolve_faction_in_tx_at_tick(&mut tx, 1, 1, 9)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let (_snaps, events) = {
        let mut conn = state.pool.acquire().await.unwrap();
        crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut conn, 1)
            .await
            .unwrap()
    };
    let kinds_and_ticks: Vec<(&str, i64)> = events
        .iter()
        .map(|e| (e.kind.as_str(), e.tick_number))
        .collect();
    assert_eq!(
        kinds_and_ticks,
        vec![
            ("war_declared", 7),
            ("war_ended", 9),
            ("alliance_left", 9),
            ("alliance_dissolved", 9),
        ]
    );
    assert_eq!(events[2].payload["reason"], "extinct");
    assert_eq!(events[3].payload["name"], "星屑同盟");
}

#[tokio::test]
async fn war_declared_auto_defenders_excludes_truce_waiting_allies() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'Atk', 1, 1, '2026'), (2, 1, 'Def', 2, 2, '2026'),
                (3, 1, 'DefAllyActive', 3, 3, '2026'), (4, 1, 'DefAllyTruce', 4, 4, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '防衛同盟', 5)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members (season_id, alliance_id, faction_id)
         VALUES (1, 1, 2), (1, 1, 3), (1, 1, 4)",
    )
    .execute(&pool)
    .await
    .unwrap();
    // 勢力 4 は攻撃側 (1) と不可侵中なので即時開戦しない
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (1, 1, 4, 5, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        let _ = crate::db::wars::declare_at_tick(&mut *tx, 1, 1, 2, "2026", 5)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let mut conn = pool.acquire().await.unwrap();
    let (_snaps, events) =
        crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut conn, 1)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "war_declared");
    assert_eq!(events[0].payload["auto_defenders"], serde_json::json!([3]));
}

#[tokio::test]
async fn prune_fallback_prunes_events_from_deleted_extra_tick_zero_frames() {
    let pool = init_memory_db().await.unwrap();
    let gz = crate::timelapse::compress_gzip_fast(&vec![0u8; 4 * 4 * 8]).unwrap();

    for i in 1..=3_i64 {
        sqlx::query(
            "INSERT INTO timelapse_events (id, season_id, tick_number, kind, payload_json, created_at)
             VALUES (?, 1, 0, 'alliance_formed', '{}', '2026')",
        )
        .bind(i)
        .execute(&pool)
        .await
        .unwrap();
    }
    // tick_number = 0 が 3 枚（id=1: ev=1, id=2: ev=2, id=3: ev=3）で上限 2 へ prune -> id=2 が削除される
    for (id, ev) in [(1, 1), (2, 2), (3, 3)] {
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, last_event_id, created_at)
             VALUES (?, 1, 0, 4, 4, ?, 0, ?, '2026')",
        )
        .bind(id)
        .bind(&gz)
        .bind(ev)
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut tx = begin_immediate(&pool).await.unwrap();
    let deleted = crate::state::tick_exec::prune_excess_timelapse_frames_in_tx(
        &mut tx,
        1,
        2,
        Some(3),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(deleted, 1);

    let remaining_events: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_events WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    // 残存する tick=0 フレーム id=1 (ev=1), id=3 (ev=3) があるので max_zero_ev = 3 となりイベント 1,2,3 は残る（id=3 の区間に入るため）。
    // さらに id=3 を tick_number=1 にした場合は id=2 のイベント (ev=2) が削除されることも検証する。
    assert_eq!(remaining_events, vec![1, 2, 3]);

    // 続いて id=3 を tick_number=1、id=4 を tick_number=0 (ev=2) として prune した場合の検証
    sqlx::query("UPDATE timelapse_frames SET tick_number = 1 WHERE id = 3")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, last_event_id, created_at)
         VALUES (4, 1, 0, 4, 4, ?, 0, 2, '2026')",
    )
    .bind(&gz)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx2 = begin_immediate(&pool).await.unwrap();
    let deleted2 = crate::state::tick_exec::prune_excess_timelapse_frames_in_tx(
        &mut tx2,
        1,
        2,
        Some(3),
    )
    .await
    .unwrap();
    tx2.commit().await.unwrap();
    assert_eq!(deleted2, 1);

    let remaining_events_after: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_events WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_events_after, vec![1, 3]);
}

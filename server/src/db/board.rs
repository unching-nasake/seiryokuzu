#[cfg(test)]
use super::begin_immediate;
use super::now_rfc3339;
use crate::board::{
    Board, CellEncirclement, CHUNK_BYTE_LEN, CHUNK_SIZE, DEV_CHUNK_BYTE_LEN,
    PAINTER_CHUNK_BYTE_LEN,
};
use crate::map_gen::{generate_terrain, MapGenParams};
#[cfg(test)]
use rand::Rng;
use sqlx::{Row, SqlitePool};

/// 指定シーズンのマップメタデータを SQLite から読み込み、妥当性を検証して返す
pub async fn load_map_meta(
    pool: &SqlitePool,
    season_id: i64,
) -> Result<Option<MapGenParams>, String> {
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| format!("マップメタ読込用接続取得失敗: {e}"))?;
    load_map_meta_in_conn(&mut conn, season_id).await
}

/// 既存接続／トランザクション上で指定シーズンのマップメタデータを読み込み検証する
pub(super) async fn load_map_meta_in_conn(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
) -> Result<Option<MapGenParams>, String> {
    let meta_row = sqlx::query(
        "SELECT board_width, board_height, land_ratio_pct, continent_ratio_pct, max_island_count, max_lake_count, max_lake_area_pct, seed FROM season_map_meta WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| format!("マップメタ読込失敗: {}", e))?;

    let Some(meta) = meta_row else {
        return Ok(None);
    };

    let raw_size = meta
        .try_get::<i64, _>("board_width")
        .map_err(|e| format!("マップメタデータの盤面幅の型が不正です (season_id={season_id}): {e}"))?;
    let raw_height = meta
        .try_get::<i64, _>("board_height")
        .map_err(|e| format!("マップメタデータの盤面高さの型が不正です (season_id={season_id}): {e}"))?;
    let raw_land = meta
        .try_get::<i64, _>("land_ratio_pct")
        .map_err(|e| format!("マップメタデータの陸地割合の型が不正です (season_id={season_id}): {e}"))?;
    let raw_continent_ratio = meta
        .try_get::<i64, _>("continent_ratio_pct")
        .map_err(|e| format!("マップメタデータの大陸割合の型が不正です (season_id={season_id}): {e}"))?;
    let raw_max_island_count = meta
        .try_get::<Option<i64>, _>("max_island_count")
        .map_err(|e| format!("マップメタデータの島数上限の型が不正です (season_id={season_id}): {e}"))?;
    let raw_seed = meta
        .try_get::<i64, _>("seed")
        .map_err(|e| format!("マップメタデータのシード値の型が不正です (season_id={season_id}): {e}"))?;
    let width = usize::try_from(raw_size).map_err(|_| {
        format!(
            "マップメタデータの盤面サイズが不正です (season_id={}, board_width={})",
            season_id, raw_size
        )
    })?;
    let height = usize::try_from(raw_height).map_err(|_| {
        format!("マップメタデータの盤面高さが不正です (season_id={season_id}, board_height={raw_height})")
    })?;
    let max_island_count = match raw_max_island_count {
        Some(v) => Some(u32::try_from(v).map_err(|_| {
            format!(
                "マップメタデータの島数上限が不正です (season_id={}, max_island_count={})",
                season_id, v
            )
        })?),
        None => None,
    };
    let params = MapGenParams {
        width,
        height,
        land_ratio_pct: u32::try_from(raw_land).map_err(|_| {
            format!(
                "マップメタデータの陸地割合が不正です (season_id={}, land_ratio_pct={})",
                season_id, raw_land
            )
        })?,
        continent_ratio_pct: u32::try_from(raw_continent_ratio).map_err(|_| {
            format!(
                "マップメタデータの大陸割合が不正です (season_id={}, continent_ratio_pct={})",
                season_id, raw_continent_ratio
            )
        })?,
        max_island_count,
        max_lake_count: meta.try_get::<Option<u32>, _>("max_lake_count")
            .map_err(|e| format!("マップメタデータの湖数上限が不正です (season_id={season_id}): {e}"))?,
        max_lake_area_pct: meta.try_get("max_lake_area_pct")
            .map_err(|e| format!("湖の最大面積が不正です (season_id={season_id}): {e}"))?,
        seed: u64::try_from(raw_seed).map_err(|_| {
            format!(
                "マップメタデータのシード値が不正です (season_id={}, seed={})",
                season_id, raw_seed
            )
        })?,
    };
    params.validate().map_err(|msg| {
        format!(
            "マップメタデータが不正です (season_id={}): {}",
            season_id, msg
        )
    })?;

    Ok(Some(params))
}

/// 指定シーズンの既存盤面を SQLite から読み込む（メタデータ・チャンクが両方無い場合は `Ok(None)`）
/// メタデータ欠損やチャンク数/サイズ不整合など部分破損時はサイレント上書きを防ぐためエラーを返す
pub async fn load_existing_board_only(
    pool: &SqlitePool,
    season_id: i64,
) -> Result<Option<(Board, MapGenParams)>, String> {
    if let Some(params) = load_map_meta(pool, season_id).await? {
        let (width, height) = (params.width, params.height);
        let expected_chunks = (width / CHUNK_SIZE) * (height / CHUNK_SIZE);
        let rows = sqlx::query("SELECT chunk_id, data FROM chunks WHERE season_id = ?")
            .bind(season_id)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("チャンク読込失敗: {}", e))?;

        if rows.len() != expected_chunks {
            return Err(format!(
                "チャンク数が一致しません (season_id={}, expected={}, got={})",
                season_id,
                expected_chunks,
                rows.len()
            ));
        }

        let expected_chunks_i64 = expected_chunks as i64;
        let mut seen_ids = std::collections::HashSet::with_capacity(expected_chunks);
        let mut board = Board::from_terrain(width, height, &vec![0u8; width * height]);
        for row in &rows {
            let cid: i64 = row
                .try_get("chunk_id")
                .map_err(|e| format!("チャンクIDの型が不正です (season_id={season_id}): {e}"))?;
            let data: &[u8] = row
                .try_get("data")
                .map_err(|e| format!("チャンクデータ取得失敗 (season_id={}): {}", season_id, e))?;
            if cid < 0 || cid >= expected_chunks_i64 {
                return Err(format!(
                    "不正なチャンクIDが存在します (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if !seen_ids.insert(cid) {
                return Err(format!(
                    "チャンクIDが重複しています (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if data.len() != CHUNK_BYTE_LEN {
                return Err(format!(
                    "チャンクサイズが不正です (season_id={}, chunk_id={}, expected={}, got={})",
                    season_id,
                    cid,
                    CHUNK_BYTE_LEN,
                    data.len()
                ));
            }
            board.load_chunk_bytes(cid as usize, data)?;
        }

        // 塗りプレイヤーサイドカーチャンクは未記録チャンクを省略（疎保存）しているため、存在するチャンクのみ読み込む
        let painter_rows =
            sqlx::query("SELECT chunk_id, data FROM cell_painter_chunks WHERE season_id = ?")
                .bind(season_id)
                .fetch_all(pool)
                .await
                .map_err(|e| format!("塗りプレイヤーチャンク読込失敗: {}", e))?;
        let mut seen_painter_ids = std::collections::HashSet::with_capacity(painter_rows.len());
        for row in &painter_rows {
            let cid: i64 = row.try_get("chunk_id").map_err(|e| {
                format!("塗りプレイヤーチャンクIDの型が不正です (season_id={season_id}): {e}")
            })?;
            let data: &[u8] = row.try_get("data").map_err(|e| {
                format!(
                    "塗りプレイヤーチャンクデータ取得失敗 (season_id={}): {}",
                    season_id, e
                )
            })?;
            if cid < 0 || cid >= expected_chunks_i64 {
                return Err(format!(
                    "不正な塗りプレイヤーチャンクIDが存在します (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if !seen_painter_ids.insert(cid) {
                return Err(format!(
                    "塗りプレイヤーチャンクIDが重複しています (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if data.len() != PAINTER_CHUNK_BYTE_LEN {
                return Err(format!(
                    "塗りプレイヤーチャンクサイズが不正です (season_id={}, chunk_id={}, expected={}, got={})",
                    season_id,
                    cid,
                    PAINTER_CHUNK_BYTE_LEN,
                    data.len()
                ));
            }
            board.load_painter_chunk_bytes(cid as usize, data)?;
        }

        // マス開発度サイドカーチャンクも疎保存のため、存在するチャンクのみ読み込む
        let dev_rows =
            sqlx::query("SELECT chunk_id, data FROM cell_development_chunks WHERE season_id = ?")
                .bind(season_id)
                .fetch_all(pool)
                .await
                .map_err(|e| format!("開発度チャンク読込失敗: {}", e))?;
        let mut seen_dev_ids = std::collections::HashSet::with_capacity(dev_rows.len());
        for row in &dev_rows {
            let cid: i64 = row.try_get("chunk_id").map_err(|e| {
                format!("開発度チャンクIDの型が不正です (season_id={season_id}): {e}")
            })?;
            let data: &[u8] = row.try_get("data").map_err(|e| {
                format!(
                    "開発度チャンクデータ取得失敗 (season_id={}): {}",
                    season_id, e
                )
            })?;
            if cid < 0 || cid >= expected_chunks_i64 {
                return Err(format!(
                    "不正な開発度チャンクIDが存在します (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if !seen_dev_ids.insert(cid) {
                return Err(format!(
                    "開発度チャンクIDが重複しています (season_id={}, chunk_id={})",
                    season_id, cid
                ));
            }
            if data.len() != DEV_CHUNK_BYTE_LEN {
                return Err(format!(
                    "開発度チャンクサイズが不正です (season_id={}, chunk_id={}, expected={}, got={})",
                    season_id,
                    cid,
                    DEV_CHUNK_BYTE_LEN,
                    data.len()
                ));
            }
            board.load_development_chunk_bytes(cid as usize, data)?;
        }

        // 包囲経過状態は疎保存のため、存在するエントリのうち現在の盤面所有勢力と一致する非中核陸地のみ復元する
        let enc_rows = sqlx::query(
            "SELECT cell_idx, owner_faction_id, ticks FROM cell_encirclement WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("包囲状態読込失敗: {}", e))?;
        let total_cells = board.cells.len();
        for row in enc_rows {
            let raw_idx: i64 = row
                .try_get("cell_idx")
                .map_err(|e| format!("包囲状態データの cell_idx の型が不正です (season_id={season_id}): {e}"))?;
            let raw_owner: i64 = row
                .try_get("owner_faction_id")
                .map_err(|e| format!("包囲状態データの owner_faction_id の型が不正です (season_id={season_id}): {e}"))?;
            let raw_ticks: i64 = row
                .try_get("ticks")
                .map_err(|e| format!("包囲状態データの ticks の型が不正です (season_id={season_id}): {e}"))?;
            let (Ok(idx), Ok(owner), Ok(ticks)) = (
                usize::try_from(raw_idx),
                u16::try_from(raw_owner),
                u8::try_from(raw_ticks),
            ) else {
                continue;
            };
            if idx < total_cells && owner != 0 && ticks > 0 {
                let cell = board.cells[idx];
                if cell.is_land() && cell.faction_id == owner && !cell.is_core() {
                    board.cell_encirclement.insert(
                        idx,
                        CellEncirclement {
                            owner_faction_id: owner,
                            ticks,
                        },
                    );
                }
            }
        }
        return Ok(Some((board, params)));
    }

    // メタデータ不在でもチャンクが残存している場合は部分破損とみなし、サイレント上書きを防止する
    let has_orphan_chunk: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM chunks WHERE season_id = ? LIMIT 1")
            .bind(season_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("チャンク存在確認失敗: {}", e))?;
    if has_orphan_chunk.is_some() {
        return Err(format!(
            "シーズン {} のマップメタデータが欠損していますがチャンクデータが存在します",
            season_id
        ));
    }

    Ok(None)
}

/// 盤面を SQLite から読み込む。未初期化の場合はデフォルト設定で新規生成して永続化する
#[cfg(test)]
pub async fn load_or_init_board(
    pool: &SqlitePool,
    season_id: i64,
    seed_override: Option<u64>,
) -> Result<(Board, MapGenParams), String> {
    if let Some((board, params)) = load_existing_board_only(pool, season_id).await? {
        return Ok((board, params));
    }

    // 新規シーズン初期化（デフォルト 250×250, 陸地35%, 大陸割合95%, 島最大20個, 湖最大10個, JS安全整数範囲のランダムシード）
    let seed = seed_override.unwrap_or_else(|| rand::thread_rng().gen_range(1..=(1u64 << 50)));
    let params = MapGenParams::default_with_seed(seed);
    let board = init_and_persist_new_board(pool, season_id, &params).await?;
    Ok((board, params))
}

/// 指定パラメータで地形生成・盤面構築をインメモリで実行する（DB ロック外で呼ぶこと）
pub fn build_new_board_in_memory(params: &MapGenParams) -> Result<Board, String> {
    params.validate()?;
    let (width, height) = (params.width, params.height);
    let terrain = generate_terrain(params);
    let board = Board::from_terrain(width, height, &terrain);
    // 非同期ハンドラ上で初回 100万マス BFS が走らないよう地形トポロジを事前構築する
    let _ = board.get_or_build_terrain_topology();
    Ok(board)
}

/// 抽出済みチャンクバイト列とマップメタデータを既存トランザクション内へ永続化する
pub async fn persist_board_chunks_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    params: &MapGenParams,
    chunk_blobs: &[Vec<u8>],
) -> Result<(), String> {
    let now = now_rfc3339();

    // 旧チャンクを削除してから新チャンクを一括保存
    sqlx::query("DELETE FROM chunks WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("旧チャンク削除失敗: {}", e))?;
    sqlx::query("DELETE FROM cell_painter_chunks WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("旧塗りプレイヤーチャンク削除失敗: {}", e))?;
    sqlx::query("DELETE FROM cell_development_chunks WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("旧開発度チャンク削除失敗: {}", e))?;
    sqlx::query("DELETE FROM cell_encirclement WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("旧包囲状態削除失敗: {}", e))?;

    let (width, height) = (params.width, params.height);
    sqlx::query(
        r#"
        INSERT INTO season_map_meta
        (season_id, board_width, board_height, land_ratio_pct, continent_ratio_pct, max_island_count, max_lake_count, max_lake_area_pct, seed, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(season_id) DO UPDATE SET
            board_width = excluded.board_width,
            board_height = excluded.board_height,
            land_ratio_pct = excluded.land_ratio_pct,
            continent_ratio_pct = excluded.continent_ratio_pct,
            max_island_count = excluded.max_island_count,
            max_lake_count = excluded.max_lake_count,
            max_lake_area_pct = excluded.max_lake_area_pct,
            seed = excluded.seed,
            updated_at = excluded.updated_at
        "#,
    )
    .bind(season_id)
    .bind(width as i64)
    .bind(height as i64)
    .bind(params.land_ratio_pct as i64)
    .bind(params.continent_ratio_pct as i64)
    .bind(params.max_island_count.map(|v| v as i64))
    .bind(params.max_lake_count)
    .bind(params.max_lake_area_pct)
    .bind(params.seed as i64)
    .bind(&now)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("マップメタ保存失敗: {}", e))?;

    upsert_chunks(tx, season_id, &now, chunk_blobs.iter().enumerate()).await
        .map_err(|e| format!("初期チャンク保存失敗: {e}"))?;
    Ok(())
}

/// 生成済み盤面メタデータとチャンク群を既存トランザクション内へ永続化する
#[cfg(test)]
pub async fn persist_board_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    params: &MapGenParams,
    board: &Board,
) -> Result<(), String> {
    // ダーティフラグを回収しつつ全チャンクを抽出してから保存する
    let _ = board.take_dirty_chunks();
    let _ = board.take_painter_dirty_chunks();
    let chunk_blobs: Vec<Vec<u8>> = (0..board.total_chunks)
        .map(|chunk_id| board.extract_chunk_bytes(chunk_id))
        .collect();
    persist_board_chunks_in_tx(tx, season_id, params, &chunk_blobs).await?;
    let painter_payloads: Vec<(usize, Vec<u8>)> = (0..board.total_chunks)
        .filter_map(|chunk_id| {
            let blob = board.extract_painter_chunk_bytes(chunk_id);
            if blob.iter().any(|&b| b != 0) {
                Some((chunk_id, blob))
            } else {
                None
            }
        })
        .collect();
    if !painter_payloads.is_empty() {
        save_painter_chunks_in_tx(tx, season_id, &painter_payloads)
            .await
            .map_err(|e| format!("初期塗りプレイヤーチャンク保存失敗: {}", e))?;
    }
    let _ = board.take_development_dirty_chunks();
    let dev_payloads: Vec<(usize, Vec<u8>)> = (0..board.total_chunks)
        .filter_map(|chunk_id| {
            let blob = board.extract_development_chunk_bytes(chunk_id);
            if blob.iter().any(|&b| b != 0) {
                Some((chunk_id, blob))
            } else {
                None
            }
        })
        .collect();
    if !dev_payloads.is_empty() {
        save_development_chunks_in_tx(tx, season_id, &dev_payloads)
            .await
            .map_err(|e| format!("初期開発度チャンク保存失敗: {}", e))?;
    }
    Ok(())
}

/// 指定パラメータで盤面を新規生成し、既存トランザクション内でチャンクとメタデータを保存する（テストラッパー）
#[cfg(test)]
pub async fn init_and_persist_new_board_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    params: &MapGenParams,
) -> Result<Board, String> {
    let params_copy = *params;
    let board = tokio::task::spawn_blocking(move || build_new_board_in_memory(&params_copy))
        .await
        .map_err(|e| format!("盤面生成タスク失敗: {}", e))??;
    persist_board_in_tx(tx, season_id, params, &board).await?;
    Ok(board)
}

/// 指定パラメータで盤面を新規生成し、SQLite のチャンクとメタデータを単一トランザクションで全保存する
#[cfg(test)]
pub async fn init_and_persist_new_board(
    pool: &SqlitePool,
    season_id: i64,
    params: &MapGenParams,
) -> Result<Board, String> {
    // 地形生成・盤面構築は CPU 負荷が高いためブロッキングスレッドプールへオフロード
    let params_copy = *params;
    let board = tokio::task::spawn_blocking(move || build_new_board_in_memory(&params_copy))
        .await
        .map_err(|e| format!("盤面生成タスク失敗: {}", e))??;

    let mut tx = begin_immediate(pool)
        .await
        .map_err(|e| format!("トランザクション開始失敗: {}", e))?;

    persist_board_in_tx(&mut tx, season_id, params, &board).await?;

    tx.commit()
        .await
        .map_err(|e| format!("盤面初期化コミット失敗: {}", e))?;

    Ok(board)
}

/// マップ再生成・新シーズン切替時にユーザー・セッション・勢力・外交テーブルを全削除し、AUTOINCREMENT シーケンスをリセットする（管理者セッション・過去ログ・タイムラプスは維持）
pub async fn reset_season_entities_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> Result<(), String> {
    for (table, label) in [
        ("sessions", "セッション"),
        ("push_subscriptions", "Web Push購読"),
        ("user_notifications", "ユーザー通知"),
        ("faction_join_requests", "参加申請"),
        ("faction_create_cooldowns", "勢力設立インターバル"),
        ("faction_join_request_cooldowns", "参加申請インターバル"),
        ("faction_members", "勢力メンバー"),
        ("ceasefire_schedules", "停戦予定"),
        ("ceasefire_cooldowns", "停戦再提案制限"),
        ("alliance_cooldowns", "同盟再加盟待機"),
        ("protectorate_cooldowns", "保護国再締結待機"),
        ("protectorate_proposals", "保護国提案"),
        ("protectorates", "保護国"),
        ("alliance_requests", "同盟加盟申請"),
        ("alliance_invites", "同盟招待"),
        ("alliance_members", "同盟加盟"),
        ("alliances", "同盟"),
        ("diplomacy_wars", "戦争"),
        ("war_wait", "参戦待機"),
        ("war_offers", "一括停戦提案"),
        ("war_members", "参戦勢力"),
        ("campaign_groups", "統合戦争"),
        ("campaign_history", "戦争の変遷"),
        ("campaigns", "参戦記録"),
        ("ceasefire_proposals", "停戦提案"),
        ("diplomacy_truces", "停戦期間"),
        ("cession_proposals", "割譲提案"),
        ("point_transfer_proposals", "ポイント要求"),
        ("point_mutation_ops", "ポイント操作履歴"),
        ("cell_encirclement", "包囲経過状態"),
        ("factions", "勢力"),
        ("users", "ユーザー"),
    ] {
        let sql = format!("DELETE FROM {}", table);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("{}リセット失敗: {}", label, e))?;
    }
    let pending_batch_like = format!("{}%", crate::ws::PENDING_BATCH_LOG_PREFIX);
    sqlx::query("DELETE FROM game_settings WHERE key LIKE ?")
        .bind(&pending_batch_like)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("未公開一括塗りログリセット失敗: {}", e))?;
    // factions.id は盤面セル上 u16 (1..=65535) 制約があるため、シーズンを跨いで枯渇しないよう対象テーブルの AUTOINCREMENT シーケンスをリセットする
    let has_seq_table: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence'",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| format!("sqlite_sequence 確認失敗: {}", e))?;
    // 配信中の旧購読や通知整理バッチとの ID 衝突を防ぐため push_subscriptions / user_notifications の採番は維持する。
    if has_seq_table.is_some() {
        sqlx::query(
            "DELETE FROM sqlite_sequence WHERE name IN ('factions', 'users', 'faction_join_requests', 'ceasefire_proposals', 'cession_proposals', 'point_transfer_proposals', 'alliances', 'alliance_members', 'alliance_invites', 'alliance_requests', 'campaigns', 'war_offers')",
        )
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("sqlite_sequence リセット失敗: {}", e))?;
    }
    // ID 再採番を跨いだ管理画面からの誤削除・誤統合を防ぐため永続リセット世代を進める
    let current_entity_gen: i64 =
        sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'entity_generation'")
            .fetch_optional(&mut **tx)
            .await
            .map_err(|e| format!("entity_generation 読み込み失敗: {}", e))?
            .and_then(|v: String| v.trim().parse::<i64>().ok())
            .unwrap_or(0);
    let next_entity_gen = current_entity_gen.saturating_add(1);
    super::save_setting_in_tx(tx, "entity_generation", &next_entity_gen.to_string())
        .await
        .map_err(|e| format!("entity_generation 保存失敗: {}", e))?;
    Ok(())
}

/// 既存トランザクション内でチャンク群を SQLite へ保存する
pub async fn save_chunks_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    chunks: &[(usize, Vec<u8>)],
) -> Result<(), sqlx::Error> {
    if chunks.is_empty() {
        return Ok(());
    }
    let now = now_rfc3339();
    upsert_chunks(tx, season_id, &now, chunks.iter().map(|(id, blob)| (*id, blob))).await
}

async fn upsert_chunks<'a>(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    now: &str,
    mut chunks: impl Iterator<Item = (usize, &'a Vec<u8>)>,
) -> Result<(), sqlx::Error> {
    // SQLite のバインド上限と一時メモリを抑え、64チャンクずつ書き込む。
    let mut batch = Vec::with_capacity(chunks.size_hint().0.min(64));
    loop {
        batch.clear();
        batch.extend(chunks.by_ref().take(64));
        if batch.is_empty() {
            return Ok(());
        }
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO chunks (season_id, chunk_id, data, updated_at) ",
        );
        qb.push_values(&batch, |mut b, &(id, blob)| {
            b.push_bind(season_id).push_bind(id as i64).push_bind(blob).push_bind(now);
        });
        qb.push(" ON CONFLICT(season_id, chunk_id) DO UPDATE SET data=excluded.data, updated_at=excluded.updated_at");
        qb.build().execute(&mut **tx).await?;
    }
}

/// ダーティチャンク群を単一トランザクションで SQLite へバッチ保存する
#[cfg(test)]
pub async fn save_chunks_batch(
    pool: &SqlitePool,
    season_id: i64,
    chunks: &[(usize, Vec<u8>)],
) -> Result<(), sqlx::Error> {
    if chunks.is_empty() {
        return Ok(());
    }
    let mut tx = begin_immediate(pool).await?;
    save_chunks_in_tx(&mut tx, season_id, chunks).await?;
    tx.commit().await?;
    Ok(())
}

/// 既存トランザクション内で塗りプレイヤーチャンク群を SQLite へ保存する（全0チャンクは削除して疎保存）
pub async fn save_painter_chunks_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    chunks: &[(usize, Vec<u8>)],
) -> Result<(), sqlx::Error> {
    if chunks.is_empty() {
        return Ok(());
    }
    let now = now_rfc3339();
    for batch in chunks.chunks(64) {
        // 同一IDが複数回含まれても最後の更新を優先する。
        let mut seen = std::collections::HashSet::with_capacity(batch.len());
        let (empty, writes): (Vec<_>, Vec<_>) = batch.iter().rev()
            .filter(|(id, _)| seen.insert(*id))
            .partition(|(_, blob)| blob.iter().all(|&byte| byte == 0));
        if !empty.is_empty() {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "DELETE FROM cell_painter_chunks WHERE season_id = ",
            );
            q.push_bind(season_id).push(" AND chunk_id IN (");
            let mut ids = q.separated(",");
            for (id, _) in empty {
                ids.push_bind(*id as i64);
            }
            q.push(")").build().execute(&mut **tx).await?;
        }
        if !writes.is_empty() {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO cell_painter_chunks (season_id, chunk_id, data, updated_at) ",
            );
            q.push_values(writes, |mut row, (id, blob)| {
                row.push_bind(season_id).push_bind(*id as i64).push_bind(blob).push_bind(&now);
            });
            q.push(" ON CONFLICT(season_id, chunk_id) DO UPDATE SET data=excluded.data, updated_at=excluded.updated_at");
            q.build().execute(&mut **tx).await?;
        }
    }
    Ok(())
}

/// 塗りプレイヤーチャンク群を単一トランザクションで SQLite へバッチ保存する
#[cfg(test)]
pub async fn save_painter_chunks_batch(
    pool: &SqlitePool,
    season_id: i64,
    chunks: &[(usize, Vec<u8>)],
) -> Result<(), sqlx::Error> {
    if chunks.is_empty() {
        return Ok(());
    }
    let mut tx = begin_immediate(pool).await?;
    save_painter_chunks_in_tx(&mut tx, season_id, chunks).await?;
    tx.commit().await?;
    Ok(())
}

/// 既存トランザクション内で開発度チャンク群を SQLite へ保存する（全0チャンクは削除して疎保存）
pub async fn save_development_chunks_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    chunks: &[(usize, Vec<u8>)],
) -> Result<(), sqlx::Error> {
    if chunks.is_empty() {
        return Ok(());
    }
    let now = now_rfc3339();
    for batch in chunks.chunks(64) {
        let mut seen = std::collections::HashSet::with_capacity(batch.len());
        let (empty, writes): (Vec<_>, Vec<_>) = batch
            .iter()
            .rev()
            .filter(|(id, _)| seen.insert(*id))
            .partition(|(_, blob)| blob.iter().all(|&byte| byte == 0));
        if !empty.is_empty() {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "DELETE FROM cell_development_chunks WHERE season_id = ",
            );
            q.push_bind(season_id).push(" AND chunk_id IN (");
            let mut ids = q.separated(",");
            for (id, _) in empty {
                ids.push_bind(*id as i64);
            }
            q.push(")").build().execute(&mut **tx).await?;
        }
        if !writes.is_empty() {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO cell_development_chunks (season_id, chunk_id, data, updated_at) ",
            );
            q.push_values(writes, |mut row, (id, blob)| {
                row.push_bind(season_id)
                    .push_bind(*id as i64)
                    .push_bind(blob)
                    .push_bind(&now);
            });
            q.push(" ON CONFLICT(season_id, chunk_id) DO UPDATE SET data=excluded.data, updated_at=excluded.updated_at");
            q.build().execute(&mut **tx).await?;
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct EncirclementDiff {
    pub(crate) owner_changes: Vec<usize>,
    clear: bool,
    removed: Vec<usize>,
    use_bulk_increment: bool,
    upserts: Vec<(usize, CellEncirclement)>,
}

pub fn prepare_encirclement_diff(
    prev: &std::collections::HashMap<usize, CellEncirclement>,
    next: &std::collections::HashMap<usize, CellEncirclement>,
) -> EncirclementDiff {
    if next.is_empty() {
        return EncirclementDiff { clear: !prev.is_empty(), ..Default::default() };
    }
    let mut removed: Vec<usize> = Vec::new();
    let mut owner_changes = Vec::new();
    let mut surviving_count = 0usize;
    let mut incremented_count = 0usize;
    for (&idx, &old_e) in prev {
        match next.get(&idx) {
            Some(&new_e) if new_e.owner_faction_id != 0 && new_e.ticks > 0 => {
                surviving_count += 1;
                if new_e.owner_faction_id == old_e.owner_faction_id
                    && old_e.ticks.checked_add(1) == Some(new_e.ticks)
                {
                    incremented_count += 1;
                }
            }
            other => {
                if other.is_none() { owner_changes.push(idx); }
                removed.push(idx);
            }
        }
    }

    // 残存セルの過半数が ticks + 1 の一括進行であれば単一 UPDATE で進め、差分のみ UPSERT する
    let use_bulk_increment = incremented_count > 0 && incremented_count * 2 >= surviving_count;
    let mut upserts: Vec<(usize, CellEncirclement)> = Vec::new();
    for (&idx, &new_e) in next {
        let previous = prev.get(&idx);
        if previous.map(|e| e.owner_faction_id) != Some(new_e.owner_faction_id) {
            owner_changes.push(idx);
        }
        if new_e.owner_faction_id == 0 || new_e.ticks == 0 {
            continue;
        }
        let needs_upsert = match previous {
            None => true,
            Some(&old_e) => {
                if use_bulk_increment {
                    !(new_e.owner_faction_id == old_e.owner_faction_id
                        && old_e.ticks.checked_add(1) == Some(new_e.ticks))
                } else {
                    new_e != old_e
                }
            }
        };
        if needs_upsert {
            upserts.push((idx, new_e));
        }
    }

    removed.sort_unstable();
    upserts.sort_unstable_by_key(|&(idx, _)| idx);
    EncirclementDiff { owner_changes, clear: false, removed, use_bulk_increment, upserts }
}

pub async fn sync_encirclement_diff_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    diff: &EncirclementDiff,
) -> Result<(), sqlx::Error> {
    if diff.clear {
        sqlx::query("DELETE FROM cell_encirclement WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut **tx)
            .await?;
        return Ok(());
    }
    if !diff.removed.is_empty() {
        delete_encirclement_cells_in_tx(tx, season_id, &diff.removed).await?;
    }
    if diff.use_bulk_increment {
        sqlx::query("UPDATE cell_encirclement SET ticks = ticks + 1 WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut **tx)
            .await?;
    }

    let upserts = &diff.upserts;
    if !upserts.is_empty() {
        for chunk in upserts.chunks(200) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) ",
            );
            qb.push_values(chunk, |mut b, &(idx, entry)| {
                b.push_bind(season_id)
                    .push_bind(idx as i64)
                    .push_bind(i64::from(entry.owner_faction_id))
                    .push_bind(i64::from(entry.ticks));
            });
            qb.push(
                " ON CONFLICT(season_id, cell_idx) DO UPDATE SET owner_faction_id = excluded.owner_faction_id, ticks = excluded.ticks",
            );
            qb.build().execute(&mut **tx).await?;
        }
    }
    Ok(())
}

/// 既存トランザクション内で指定シーズンの包囲経過状態を一括置換保存する
pub async fn replace_encirclement_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    encirclement: &std::collections::HashMap<usize, CellEncirclement>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM cell_encirclement WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await?;
    if encirclement.is_empty() {
        return Ok(());
    }
    let mut entries: Vec<(usize, CellEncirclement)> = encirclement
        .iter()
        .filter(|(_, e)| e.owner_faction_id != 0 && e.ticks > 0)
        .map(|(&idx, &e)| (idx, e))
        .collect();
    entries.sort_unstable_by_key(|&(idx, _)| idx);
    // SQLite のバインドパラメータ上限に余裕を持って 200 件単位で一括 INSERT する
    for chunk in entries.chunks(200) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) ",
        );
        qb.push_values(chunk, |mut b, &(idx, entry)| {
            b.push_bind(season_id)
                .push_bind(idx as i64)
                .push_bind(i64::from(entry.owner_faction_id))
                .push_bind(i64::from(entry.ticks));
        });
        qb.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// 既存トランザクション内で指定セルの包囲・補給切れ経過状態を upsert 保存する
pub async fn upsert_encirclement_cells_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    upserts: &[(usize, CellEncirclement)],
) -> Result<(), sqlx::Error> {
    if upserts.is_empty() {
        return Ok(());
    }
    for chunk in upserts.chunks(200) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) ",
        );
        qb.push_values(chunk, |mut b, &(idx, entry)| {
            b.push_bind(season_id)
                .push_bind(idx as i64)
                .push_bind(i64::from(entry.owner_faction_id))
                .push_bind(i64::from(entry.ticks));
        });
        qb.push(
            " ON CONFLICT(season_id, cell_idx) DO UPDATE SET owner_faction_id = excluded.owner_faction_id, ticks = excluded.ticks",
        );
        qb.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// 既存トランザクション内で解除済みセルの包囲経過状態を DB から削除する
pub async fn delete_encirclement_cells_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    cell_indices: &[usize],
) -> Result<(), sqlx::Error> {
    if cell_indices.is_empty() {
        return Ok(());
    }
    for chunk in cell_indices.chunks(200) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "DELETE FROM cell_encirclement WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND cell_idx IN (");
        let mut sep = qb.separated(", ");
        for &idx in chunk {
            sep.push_bind(idx as i64);
        }
        sep.push_unseparated(")");
        qb.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// 上限を戻しても、分割削除の途中にあるアーカイブは再公開しない。
pub async fn apply_timelapse_retention(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    keep: u32,
) -> Result<Vec<i64>, sqlx::Error> {
    if keep == 0 {
        return Ok(Vec::new());
    }
    sqlx::query_scalar("UPDATE timelapse_archives SET retained = 0 WHERE season_id IN (
            SELECT season_id FROM timelapse_archives WHERE retained = 1
            ORDER BY season_id DESC LIMIT -1 OFFSET ?
        ) RETURNING season_id").bind(keep).fetch_all(&mut **tx).await
}

pub async fn archive_timelapse_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    cycle: i64,
    rules: crate::board::GameRulesConfig,
) -> Result<(), sqlx::Error> {
    let schedule = crate::season::SeasonSchedule::from_rules(rules);
    sqlx::query("INSERT INTO timelapse_archives
        (season_id, season_number, start_unix, end_unix, max_layers, assimilation_required_ticks)
        SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE EXISTS(
            SELECT 1 FROM timelapse_frames WHERE season_id = ?1
        )")
        .bind(season_id).bind(cycle)
        .bind(crate::season::cycle_start_utc(cycle, schedule).timestamp())
        .bind(crate::season::cycle_end_utc(cycle, schedule).timestamp())
        .bind(rules.max_layers).bind(rules.assimilation_required_ticks)
        .execute(&mut **tx).await?;
    sqlx::query("INSERT OR REPLACE INTO faction_history (season_id, faction_id, name, color_id)
        SELECT season_id, id, name, color_id FROM factions WHERE season_id = ?")
        .bind(season_id).execute(&mut **tx).await?;
    apply_timelapse_retention(tx, rules.timelapse_retention).await?;
    Ok(())
}

/// 新シーズン切替トランザクション内でエンティティ・ログ・タイムラプス・履歴・設定を初期化し、開始ログを記録する
pub async fn finalize_season_rollover_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    cycle_id: i64,
    start_phase: crate::season::SeasonPhase,
    start_boost: bool,
    rollover_now: chrono::DateTime<chrono::Utc>,
    catchup_min_minute: i64,
) -> Result<(), String> {
    reset_season_entities_in_tx(tx).await?;

    sqlx::query("DELETE FROM player_logs WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズン行動ログ初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_frames WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_faction_names WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス勢力名履歴初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_faction_colors WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス勢力色履歴初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_alliances WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス同盟履歴初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_diplomacy_snapshots WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス外交スナップショット初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_events WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンタイムラプス出来事履歴初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM timelapse_pending_captures WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズン未確定タイムラプス初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM faction_history WHERE season_id = ?")
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズン勢力履歴初期化失敗: {}", e))?;

    sqlx::query("DELETE FROM game_settings WHERE key IN ('phase_override', 'prep_auto_start_at')")
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズンフェーズ上書き解除失敗: {}", e))?;

    sqlx::query("DELETE FROM game_settings WHERE key IN ('last_tick_hour', 'last_tick_minute')")
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("新シーズン last_tick_hour / last_tick_minute リセット失敗: {}", e))?;

    let season_id_str = season_id.to_string();
    let cycle_id_str = cycle_id.to_string();
    let reset_str = rollover_now.timestamp().to_string();
    let catchup_min_str = catchup_min_minute.to_string();
    let synced_phase_str = crate::season::format_synced_phase_setting(season_id, start_phase);
    for (key, val) in [
        ("map_regenerated_at", reset_str.as_str()),
        ("manual_tick_offset", "0"),
        ("point_settlement_elapsed_ticks", "0"),
        ("auto_frozen_season_id", "0"),
        ("last_active_season_id", season_id_str.as_str()),
        ("last_active_cycle_id", cycle_id_str.as_str()),
        ("endgame_boost_active", if start_boost { "1" } else { "0" }),
        ("last_synced_phase", synced_phase_str.as_str()),
        ("tick_catchup_min_minute", catchup_min_str.as_str()),
    ] {
        super::save_setting_in_tx(tx, key, val)
            .await
            .map_err(|e| format!("新シーズン設定({})保存失敗: {}", key, e))?;
    }

    let start_phase_label = match start_phase {
        crate::season::SeasonPhase::Preparation => "準備",
        crate::season::SeasonPhase::Active => "開催",
        crate::season::SeasonPhase::Frozen => "凍結（結果発表）",
    };
    super::insert_player_log(
        &mut **tx,
        super::PlayerLogInput::new(
            season_id,
            0,
            "システム",
            0,
            "system",
            &format!(
                "シーズン#{} 開始（{}）",
                cycle_id, start_phase_label
            ),
        ),
    )
    .await
    .map_err(|e| format!("新シーズン開始ログ記録失敗: {}", e))?;

    Ok(())
}

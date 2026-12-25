use crate::db::{board, now_rfc3339};
use sqlx::SqliteConnection;

pub(in crate::db::schema) async fn migrate_schema_v31(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
        let now = now_rfc3339();
        // 0. 残高・開発度・factionsテーブルを変更する前に、対象シーズンの盤面整合性を検証する
        let active_season_raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'last_active_season_id'")
                .fetch_optional(&mut *conn)
                .await?;
        let target_season: Option<i64> = match active_season_raw {
            Some(raw) => {
                let parsed = raw.trim().parse::<i64>().map_err(|e| {
                    sqlx::Error::Protocol(format!(
                        "last_active_season_id の値が不正です ({raw}): {e}"
                    ))
                })?;
                Some(parsed)
            }
            None => None,
        };

        let seasons_to_validate: Vec<i64> = if let Some(sid) = target_season {
            vec![sid]
        } else {
            let mut sids: Vec<i64> = sqlx::query_scalar(
                "SELECT season_id FROM season_map_meta UNION SELECT season_id FROM chunks ORDER BY 1",
            )
            .fetch_all(&mut *conn)
            .await?;
            sids.dedup();
            sids
        };

        let mut planned_dev_chunks: Vec<(i64, i64, Vec<u8>)> = Vec::new();
        for sid in seasons_to_validate {
            let meta = board::load_map_meta_in_conn(&mut *conn, sid)
                .await
                .map_err(|e| sqlx::Error::Protocol(format!("v31移行: {e}")))?;
            let chunk_rows: Vec<(i64, Vec<u8>)> =
                sqlx::query_as("SELECT chunk_id, data FROM chunks WHERE season_id = ?")
                    .bind(sid)
                    .fetch_all(&mut *conn)
                    .await?;

            let Some(params) = meta else {
                if !chunk_rows.is_empty() {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: season_map_meta が欠落しています (season_id={sid}, chunks={})",
                        chunk_rows.len()
                    )));
                }
                if target_season == Some(sid) {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: 継続シーズン (season_id={sid}) の盤面データ（season_map_meta / chunks）が欠落しています"
                    )));
                }
                continue;
            };
            let expected_chunks_i64 = ((params.width / crate::board::CHUNK_SIZE)
                .checked_mul(params.height / crate::board::CHUNK_SIZE)
                .ok_or_else(|| {
                    sqlx::Error::Protocol(format!(
                        "v31移行: 期待チャンク数がオーバーフローしました (season_id={sid}, width={}, height={})",
                        params.width, params.height
                    ))
                })?) as i64;
            if (chunk_rows.len() as i64) != expected_chunks_i64 {
                return Err(sqlx::Error::Protocol(format!(
                    "v31移行: チャンク数が一致しません (season_id={sid}, expected={expected_chunks_i64}, got={})",
                    chunk_rows.len()
                )));
            }
            let mut seen_ids = std::collections::HashSet::with_capacity(chunk_rows.len());
            for (cid, data) in chunk_rows {
                if cid < 0 || cid >= expected_chunks_i64 {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: 不正なチャンクIDが存在します (season_id={sid}, chunk_id={cid})"
                    )));
                }
                if !seen_ids.insert(cid) {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: チャンクIDが重複しています (season_id={sid}, chunk_id={cid})"
                    )));
                }
                if data.len() != crate::board::CHUNK_BYTE_LEN {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: チャンクサイズが不正です (season_id={sid}, chunk_id={cid}, expected={}, got={})",
                        crate::board::CHUNK_BYTE_LEN,
                        data.len()
                    )));
                }
                let mut dev_blob = vec![0u8; crate::board::CHUNK_CELL_COUNT];
                let mut has_nonzero = false;
                for (i, slot) in dev_blob.iter_mut().enumerate() {
                    let raw_cell: [u8; 8] = data[i * 8..i * 8 + 8].try_into().unwrap();
                    let cell = crate::board::Cell::from_le_bytes(raw_cell);
                    if cell.is_land() && cell.layers > crate::board::MAX_LAYERS_LIMIT {
                        return Err(sqlx::Error::Protocol(format!(
                            "v31移行: チャンク {cid} のセル層数が絶対上限 {} を超えています: {} (season_id={sid})",
                            crate::board::MAX_LAYERS_LIMIT,
                            cell.layers
                        )));
                    }
                    if cell.is_land() && cell.faction_id != 0 {
                        *slot = crate::board::MIN_OWNED_DEVELOPMENT;
                        has_nonzero = true;
                    }
                }
                if has_nonzero {
                    planned_dev_chunks.push((sid, cid, dev_blob));
                }
            }
        }

        // 1. factions を負残高許可・points_per_tick 廃止構成で再構築し、残高を0へ一回リセットする
        let has_sqlite_seq: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence')",
        )
        .fetch_one(&mut *conn)
        .await?;
        let saved_seq: Option<i64> = if has_sqlite_seq {
            sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'factions'")
                .fetch_optional(&mut *conn)
                .await?
        } else {
            None
        };

        // factions を参照するビューとトリガを退避・一時削除し、再構築後に元の定義をそのまま復元する
        // （PRAGMA legacy_alter_table に頼らず同一トランザクション内で原子的にロールバック可能にする）
        let dep_objects: [(&str, &str); 10] = [
            ("view", "live_alliance_members"),
            ("view", "war_roster"),
            ("view", "war_joint"),
            ("view", "joint_fronts"),
            ("view", "resolved_schedules"),
            ("trigger", "sign_camps"),
            ("trigger", "archive_group_member"),
            ("trigger", "invalidate_joint_offer"),
            ("trigger", "invalidate_leaving_pair"),
            ("trigger", "invalidate_war_offers"),
        ];
        let mut saved_dep_sqls: Vec<String> = Vec::with_capacity(dep_objects.len());
        for (obj_type, obj_name) in dep_objects {
            if let Some(sql) = sqlx::query_scalar::<_, Option<String>>(
                "SELECT sql FROM sqlite_master WHERE type = ? AND name = ?",
            )
            .bind(obj_type)
            .bind(obj_name)
            .fetch_optional(&mut *conn)
            .await?
            .flatten()
            {
                validate_dependency(&sql, obj_type, obj_name)?;
                saved_dep_sqls.push(sql);
            }
        }
        for (obj_type, obj_name) in dep_objects.into_iter().rev() {
            let kw = if obj_type == "view" { "VIEW" } else { "TRIGGER" };
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP {kw} IF EXISTS {obj_name}")))
                .execute(&mut *conn)
                .await?;
        }

        for sql in [
            r#"
            CREATE TABLE factions_v31 (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                color_id INTEGER NOT NULL,
                leader_user_id INTEGER NOT NULL,
                initial_core_used INTEGER NOT NULL DEFAULT 0,
                territory_count INTEGER NOT NULL DEFAULT 0,
                core_count INTEGER NOT NULL DEFAULT 0,
                is_extinct INTEGER NOT NULL DEFAULT 0,
                ever_had_territory INTEGER NOT NULL DEFAULT 0,
                allow_auto_paint INTEGER NOT NULL DEFAULT 1,
                allow_member_declare_war INTEGER NOT NULL DEFAULT 0,
                allow_member_recolor INTEGER NOT NULL DEFAULT 1,
                join_policy INTEGER NOT NULL DEFAULT 0,
                protection_remaining_ticks INTEGER NOT NULL DEFAULT 0,
                points INTEGER NOT NULL DEFAULT 0,
                ap_grant_cooldown_ticks INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0),
                created_at TEXT NOT NULL,
                UNIQUE (season_id, name),
                UNIQUE (season_id, color_id)
            )
            "#,
            r#"
            INSERT INTO factions_v31 (
                id, season_id, name, color_id, leader_user_id,
                initial_core_used, territory_count, core_count,
                is_extinct, ever_had_territory,
                allow_auto_paint, allow_member_declare_war, allow_member_recolor,
                join_policy, protection_remaining_ticks,
                points, ap_grant_cooldown_ticks, created_at
            )
            SELECT
                id, season_id, name, color_id, leader_user_id,
                initial_core_used, territory_count, core_count,
                is_extinct, ever_had_territory,
                allow_auto_paint, allow_member_declare_war, allow_member_recolor,
                join_policy, protection_remaining_ticks,
                0, ap_grant_cooldown_ticks, created_at
            FROM factions
            "#,
            "DROP TABLE factions",
            "ALTER TABLE factions_v31 RENAME TO factions",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }

        let max_id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM factions")
            .fetch_one(&mut *conn)
            .await?;
        let target_seq = saved_seq.unwrap_or(0).max(max_id);
        if target_seq > 0 {
            let updated = sqlx::query("UPDATE sqlite_sequence SET seq = ? WHERE name = 'factions'")
                .bind(target_seq)
                .execute(&mut *conn)
                .await?
                .rows_affected();
            if updated == 0 {
                sqlx::query("INSERT INTO sqlite_sequence (name, seq) VALUES ('factions', ?)")
                    .bind(target_seq)
                    .execute(&mut *conn)
                    .await?;
            }
        }

        for sql in [
            "CREATE INDEX idx_factions_season_order ON factions (season_id, territory_count DESC, core_count DESC, id ASC)",
            "CREATE TRIGGER remove_alliance_faction AFTER DELETE ON factions BEGIN
               DELETE FROM alliance_invites WHERE season_id=OLD.season_id AND faction_id=OLD.id;
               DELETE FROM alliance_members WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS remove_applicant AFTER DELETE ON factions BEGIN
                DELETE FROM alliance_requests WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS remove_protectorate_faction AFTER DELETE ON factions BEGIN
               DELETE FROM protectorate_proposals WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorates WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorate_cooldowns WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        for sql in saved_dep_sqls {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *conn).await?;
        }

        // 2. 進行中シーズンの全領有マスの開発度を1へ一回リセットする（空き地・海は0、疎保存）
        if let Some(sid) = target_season {
            sqlx::query("DELETE FROM cell_development_chunks WHERE season_id = ?")
                .bind(sid)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("DELETE FROM cell_development_chunks")
                .execute(&mut *conn)
                .await?;
        }
        for (sid, cid, dev_blob) in planned_dev_chunks {
            sqlx::query(
                "INSERT OR REPLACE INTO cell_development_chunks (season_id, chunk_id, data, updated_at)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(sid)
            .bind(cid)
            .bind(dev_blob)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        // 3. 変更対象・新設の管理設定のみ新既定値へ変換し、意味が変わらない設定は維持する
        if let Some(raw_rules) =
            sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'game_rules'")
                .fetch_optional(&mut *conn)
                .await?
        {
            let mut val: serde_json::Value = serde_json::from_str(&raw_rules).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: game_rules のJSON解析に失敗しました: {e}"))
            })?;
            let obj = val.as_object_mut().ok_or_else(|| {
                sqlx::Error::Protocol("v31移行: game_rules がJSONオブジェクトではありません".into())
            })?;
            obj.insert("max_development".into(), serde_json::json!(crate::board::DEFAULT_MAX_DEVELOPMENT));
            obj.insert("dev1_core_point_income".into(), serde_json::json!(crate::board::DEFAULT_DEV1_CORE_POINT_INCOME));
            obj.insert("occupied_base_upkeep".into(), serde_json::json!(crate::board::DEFAULT_OCCUPIED_BASE_UPKEEP));
            obj.insert("point_settlement_interval_ticks".into(), serde_json::json!(crate::board::DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS));
            // v31移行当時の旧仕様固定値（新方式の既定値変更に影響させない）
            obj.insert("point_ap_refill_all_cost".into(), serde_json::json!(100_000i64));
            obj.insert("supply_cut_abandon_ticks".into(), serde_json::json!(crate::board::DEFAULT_SUPPLY_CUT_ABANDON_TICKS));
            obj.insert("protectorate_point_tribute_pct".into(), serde_json::json!(crate::board::DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT));
            obj.remove("point_ap_grant_cost_per_member_ap");
            obj.remove("point_ap_grant_max_ap");
            obj.remove("protectorate_ap_tribute_pct");
            let updated_json = serde_json::to_string(&val).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: game_rules のシリアライズに失敗しました: {e}"))
            })?;
            sqlx::query(
                "INSERT INTO game_settings (key, value, updated_at) VALUES ('game_rules', ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(updated_json)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        if let Some(raw_cost) =
            sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'cost_config'")
                .fetch_optional(&mut *conn)
                .await?
        {
            let mut val: serde_json::Value = serde_json::from_str(&raw_cost).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: cost_config のJSON解析に失敗しました: {e}"))
            })?;
            let obj = val.as_object_mut().ok_or_else(|| {
                sqlx::Error::Protocol("v31移行: cost_config がJSONオブジェクトではありません".into())
            })?;
            obj.insert("dev_ap_base_cost".into(), serde_json::json!(crate::board::DEFAULT_DEV_AP_BASE_COST));
            obj.remove("dev_ap_cost_step");
            obj.remove("dev_ap_cost_increment");
            let updated_json = serde_json::to_string(&val).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: cost_config のシリアライズに失敗しました: {e}"))
            })?;
            sqlx::query(
                "INSERT INTO game_settings (key, value, updated_at) VALUES ('cost_config', ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(updated_json)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        sqlx::query(
            "INSERT INTO game_settings (key, value, updated_at) VALUES ('point_settlement_elapsed_ticks', '0', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(&now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

// v31 は旧DB内の定義をそのまま戻す。対象の CREATE 文に別の文が続く場合は拒否する。
// トリガー本体にも ; があるため、文の終端は SQLite 自身に判定させる。
fn validate_dependency(sql: &str, kind: &str, name: &str) -> Result<(), sqlx::Error> {
    let invalid = || sqlx::Error::Protocol(format!("不正なスキーマ定義: {name}"));
    let mut tokens = sql.split_whitespace();
    for expected in ["CREATE", kind] {
        if !tokens.next().is_some_and(|t| t.eq_ignore_ascii_case(expected)) {
            return Err(invalid());
        }
    }
    // 対象は dep_objects の固定 ASCII 名だけ。引用符は一組だけ許し、内部は展開しない。
    let token = tokens.next().ok_or_else(invalid)?;
    let identifier = match token.as_bytes() {
        [b'"', .., b'"'] | [b'`', .., b'`'] | [b'[', .., b']'] => &token[1..token.len() - 1],
        _ => token,
    };
    if !identifier.eq_ignore_ascii_case(name) || tokens.nth(1).is_none() || sql.contains('\0') {
        return Err(invalid());
    }
    for (i, _) in sql.match_indices(';') {
        let prefix = std::ffi::CString::new(&sql[..=i]).map_err(|_| invalid())?;
        // SAFETY: prefix は呼び出し中有効な NUL 終端文字列。SQL の実行は行わない。
        if unsafe { libsqlite3_sys::sqlite3_complete(prefix.as_ptr()) } != 0
            && !sql[i+1..].trim().is_empty()
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[test]
fn dependency_is_one_expected_create_statement() {
    let trigger = "CREATE TRIGGER t AFTER DELETE ON factions BEGIN SELECT 1; SELECT 2; END";
    assert!(validate_dependency(trigger, "trigger", "t").is_ok());
    assert!(validate_dependency(&format!("{trigger}; DROP TABLE users"), "trigger", "t").is_err());
    for sql in [
        "CREATE VIEW other AS SELECT 1",
        "CREATE VIEW [v]x AS SELECT 1",
        "CREATE VIEW [v AS SELECT 1",
        "CREATE VIEW v",
        "CREATE VIEW v AS SELECT 1; DROP TABLE users",
        "CREATE VIEW v AS SELECT 1\0",
        "CREATE TABLE v (x)",
    ] {
        assert!(validate_dependency(sql, "view", "v").is_err(), "{sql:?}");
    }
}

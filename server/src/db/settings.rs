use super::now_rfc3339;
use sqlx::{Row, SqlitePool};

/// AP設定を SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_ap_config(pool: &SqlitePool) -> Result<crate::state::ApConfig, String> {
    let Some(raw) = load_setting_strict(pool, "ap_config")
        .await
        .map_err(|e| format!("AP設定の読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::state::ApConfig::default());
    };
    let cfg = serde_json::from_str::<crate::state::ApConfig>(&raw)
        .map_err(|e| format!("AP設定のJSON形式が不正です: {}", e))?;
    cfg.validate()
        .map_err(|e| format!("AP設定の値が不正です: {}", e))?;
    Ok(cfg)
}

/// コスト設定を SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_cost_config(pool: &SqlitePool) -> Result<crate::board::CostConfig, String> {
    let Some(raw) = load_setting_strict(pool, "cost_config")
        .await
        .map_err(|e| format!("コスト設定の読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::board::CostConfig::default());
    };
    let cfg = serde_json::from_str::<crate::board::CostConfig>(&raw)
        .map_err(|e| format!("コスト設定のJSON形式が不正です: {}", e))?;
    if let Err(err) = cfg.validate() {
        // 旧バージョン（最大中核距離999マス想定）で保存済みの極端な設定は起動不能を避けるため警告付きで互換ロードする
        if cfg.validate_legacy_persisted().is_ok() {
            tracing::warn!(
                "保存済みコスト設定が海越え最大中核距離（1,998マス）上限を超過していますが、旧基準互換として読み込みます（設定更新時に見直しが必要です）: {}",
                err
            );
        } else {
            return Err(format!("コスト設定の値が不正です: {}", err));
        }
    }
    Ok(cfg)
}

/// コスト設定を SQLite の game_settings へ保存する（トランザクション内）
pub async fn save_cost_config_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    cfg: &crate::board::CostConfig,
) -> Result<(), String> {
    let json = serde_json::to_string(cfg).map_err(|e| e.to_string())?;
    save_setting_in_tx(tx, "cost_config", &json)
        .await
        .map_err(|e| format!("コスト設定の保存に失敗しました: {}", e))?;
    Ok(())
}

pub async fn save_game_rules_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    rules: &crate::board::GameRulesConfig,
) -> Result<(), String> {
    let json = serde_json::to_string(rules).map_err(|e| e.to_string())?;
    save_setting_in_tx(tx, "game_rules", &json).await.map_err(|e| e.to_string())
}

/// ゲームルール設定を SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_game_rules(pool: &SqlitePool) -> Result<crate::board::GameRulesConfig, String> {
    let Some(raw) = load_setting_strict(pool, "game_rules")
        .await
        .map_err(|e| format!("ゲームルール設定の読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::board::GameRulesConfig::default());
    };
    let cfg = serde_json::from_str::<crate::board::GameRulesConfig>(&raw)
        .map_err(|e| format!("ゲームルール設定のJSON形式が不正です: {}", e))?;
    cfg.validate()
        .map_err(|e| format!("ゲームルール設定の値が不正です: {}", e))?;
    Ok(cfg)
}

/// 汎用設定値を SQLite の game_settings から読み込む（DBエラー・型エラーを握りつぶさず呼び出し元へ返す）
pub async fn load_setting_strict(
    pool: &SqlitePool,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query("SELECT value FROM game_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    row.map(|r| r.try_get("value")).transpose()
}

/// 汎用設定値を SQLite の game_settings から読み込む（テスト用）
#[cfg(test)]
pub async fn load_setting(pool: &SqlitePool, key: &str) -> Option<String> {
    let row = sqlx::query("SELECT value FROM game_settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;
    row.try_get("value").ok()
}

/// game_settings へ設定値を保存する共通実装（プール・トランザクション両対応）
async fn save_setting_exec<'e, E>(executor: E, key: &str, value: &str) -> Result<(), sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Sqlite>,
{
    let now = now_rfc3339();
    sqlx::query(
        r#"
        INSERT INTO game_settings (key, value, updated_at)
        VALUES (?, ?, ?)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
        "#,
    )
    .bind(key)
    .bind(value)
    .bind(&now)
    .execute(executor)
    .await?;
    Ok(())
}

/// 汎用設定値を SQLite の game_settings へ保存する
pub async fn save_setting(
    pool: &SqlitePool,
    key: &str,
    value: &str,
) -> Result<(), sqlx::Error> {
    save_setting_exec(pool, key, value).await
}

/// 既存トランザクション内で game_settings へ設定値を保存する
pub async fn save_setting_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    key: &str,
    value: &str,
) -> Result<(), sqlx::Error> {
    save_setting_exec(&mut **tx, key, value).await
}

/// 勢力名の最大文字数を SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_faction_name_max_len(pool: &SqlitePool) -> Result<usize, String> {
    let Some(raw) = load_setting_strict(pool, "faction_name_max_len")
        .await
        .map_err(|e| format!("勢力名長さ制限の読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::state::DEFAULT_FACTION_NAME_MAX_LEN);
    };
    let len = raw
        .trim()
        .parse::<usize>()
        .map_err(|e| format!("勢力名長さ制限の値が不正です ({:?}): {}", raw, e))?;
    if !(2..=crate::state::MAX_FACTION_NAME_MAX_LEN).contains(&len) {
        return Err(format!(
            "勢力名長さ制限が許容範囲 (2〜{}) 外です: {}",
            crate::state::MAX_FACTION_NAME_MAX_LEN,
            len
        ));
    }
    Ok(len)
}

/// ゲームタイトルを SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_game_title(pool: &SqlitePool) -> Result<String, String> {
    let Some(raw) = load_setting_strict(pool, "game_title")
        .await
        .map_err(|e| format!("ゲームタイトルの読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::state::DEFAULT_GAME_TITLE.to_string());
    };
    crate::state::normalize_and_validate_game_title(&raw)
        .map_err(|e| format!("ゲームタイトルの値が不正です ({:?}): {}", raw, e))
}

/// 勢力ポイント単位を SQLite の game_settings から厳格に読み込む（未設定時のみデフォルト値）
pub async fn load_point_unit(pool: &SqlitePool) -> Result<String, String> {
    let Some(raw) = load_setting_strict(pool, "point_unit")
        .await
        .map_err(|e| format!("ポイント単位の読み込みに失敗しました: {}", e))?
    else {
        return Ok(crate::state::DEFAULT_POINT_UNIT.to_string());
    };
    // 旧版で保存可能だった単位は明示的に変更するまで維持する。
    let unit = crate::state::validate_point_unit_length(&raw, 8)
        .map_err(|e| format!("ポイント単位の値が不正です ({:?}): {}", raw, e))?;
    if unit.chars().count() > crate::state::MAX_POINT_UNIT_LEN {
        tracing::warn!("旧版のポイント単位を維持します。変更時には現行の文字数制限が適用されます");
    }
    Ok(unit)
}

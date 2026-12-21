//! 管理者設定の差分パッチ適用と競合検出ヘルパ。

use super::*;

#[derive(Deserialize, Clone, Debug)]
pub struct RulesPatchPayload {
    pub changes: serde_json::Map<String, serde_json::Value>,
    pub base: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum AdminRulesConfigRequest {
    Patch(RulesPatchPayload),
    Full(crate::board::GameRulesConfig),
}

/// 変更された設定項目だけを現行値へ重ね、同一項目が他画面で先に変更されていたら 409 で拒否する
#[allow(clippy::result_large_err)]
pub(super) fn merge_config_patch_with_conflict_check<T: serde::Serialize + serde::de::DeserializeOwned>(
    current: &T,
    patch: &RulesPatchPayload,
    unknown_label: &str,
    invalid_label: &str,
) -> Result<T, Response> {
    let mut cur_val = serde_json::to_value(current)
        .map_err(|e| api_internal_err("現行設定シリアライズ失敗", e))?;
    let Some(cur_obj) = cur_val.as_object_mut() else {
        return Err(api_internal_err("現行設定オブジェクト変換失敗", "not an object"));
    };
    for (key, next_val) in &patch.changes {
        let Some(current_val) = cur_obj.get(key) else {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                format!("未知の{}です: {}", unknown_label, key),
            ));
        };
        let Some(base_val) = patch.base.get(key) else {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                format!("編集元の値が不足しています: {}", key),
            ));
        };
        // JSON.stringify は整数値の倍率から小数点を除く。f64 項目だけ数値として照合する。
        let matches_current = |v: &serde_json::Value| {
            current_val == v || (current_val.is_f64() && current_val.as_f64() == v.as_f64())
        };
        if !matches_current(base_val) && !matches_current(next_val) {
            return Err(api_err_with_code(
                StatusCode::CONFLICT,
                "config_conflict",
                "同じ設定項目が別画面で先に変更されています。最新の設定を確認してから再度保存してください",
            ));
        }
    }
    for (key, next_val) in &patch.changes {
        cur_obj.insert(key.clone(), next_val.clone());
    }
    serde_json::from_value(cur_val).map_err(|_| api_err(StatusCode::BAD_REQUEST, invalid_label))
}

#[allow(clippy::result_large_err)]
pub(super) fn merge_rules_patch_with_conflict_check(
    cur_rules: &crate::board::GameRulesConfig,
    patch: &RulesPatchPayload,
) -> Result<crate::board::GameRulesConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_rules,
        patch,
        "ルール設定項目",
        "ルール設定の値が不正です",
    )?;
    if let Err(msg) = merged.validate() {
        return Err(api_err(StatusCode::BAD_REQUEST, msg));
    }
    Ok(merged)
}

#[allow(clippy::result_large_err)]
pub(super) fn merge_ap_patch_with_conflict_check(
    cur_ap: &ApConfig,
    patch: &RulesPatchPayload,
) -> Result<ApConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_ap,
        patch,
        "AP設定項目",
        "AP設定の値が不正です",
    )?;
    if let Err(msg) = merged.validate() {
        return Err(api_err(StatusCode::BAD_REQUEST, msg));
    }
    Ok(merged)
}

#[allow(clippy::result_large_err)]
pub(super) fn merge_cost_patch_with_conflict_check(
    cur_cost: &crate::board::CostConfig,
    patch: &RulesPatchPayload,
    allow_unchanged_legacy: bool,
) -> Result<crate::board::CostConfig, Response> {
    let merged = merge_config_patch_with_conflict_check(
        cur_cost,
        patch,
        "コスト設定項目",
        "コスト設定の値が不正です",
    )?;
    // 一括保存の空パッチは排他下の保存済み値と変更後の層数で互換判定へ進める
    if !(allow_unchanged_legacy && patch.changes.is_empty()) {
        if let Err(msg) = merged.validate() {
            return Err(api_err(StatusCode::BAD_REQUEST, msg));
        }
    }
    Ok(merged)
}


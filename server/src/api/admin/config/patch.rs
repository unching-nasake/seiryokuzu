//! 管理者設定の差分パッチ適用と競合検出ヘルパ。

use super::*;

#[derive(Deserialize, Clone, Debug)]
pub struct RulesPatchPayload {
    pub changes: serde_json::Map<String, serde_json::Value>,
    pub base: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PreserveDistributionFields {
    /// 全量保存 JSON に実際に含まれていたキー集合（`None` の場合は保持処理を行わない）
    pub present_keys: Option<std::collections::HashSet<String>>,
}

impl PreserveDistributionFields {
    pub(super) fn from_rules_object(obj: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self {
            present_keys: Some(obj.keys().cloned().collect()),
        }
    }

    pub(super) fn apply<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        target: &mut T,
        current: &T,
    ) {
        let Some(present) = self.present_keys.as_ref() else {
            return;
        };
        let (Ok(mut target_val), Ok(current_val)) =
            (serde_json::to_value(&*target), serde_json::to_value(current))
        else {
            return;
        };
        let (Some(target_obj), Some(current_obj)) =
            (target_val.as_object_mut(), current_val.as_object())
        else {
            return;
        };
        let mut changed = false;
        for (k, v) in current_obj {
            if !present.contains(k) {
                target_obj.insert(k.clone(), v.clone());
                changed = true;
            }
        }
        if changed {
            if let Ok(merged) = serde_json::from_value(target_val) {
                *target = merged;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum AdminRulesConfigRequest {
    Patch(RulesPatchPayload),
    Full(crate::board::GameRulesConfig),
}

#[allow(clippy::result_large_err)]
pub(super) fn parse_admin_rules_request_value(
    raw: serde_json::Value,
) -> Result<(AdminRulesConfigRequest, PreserveDistributionFields), Response> {
    let is_patch = raw
        .as_object()
        .is_some_and(|obj| obj.contains_key("changes") && obj.contains_key("base"));
    if is_patch {
        let patch: RulesPatchPayload = serde_json::from_value(raw)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("ルール設定パッチが不正です: {e}")))?;
        return Ok((AdminRulesConfigRequest::Patch(patch), PreserveDistributionFields::default()));
    }
    let preserve = raw
        .as_object()
        .map(PreserveDistributionFields::from_rules_object)
        .unwrap_or_default();
    let full: crate::board::GameRulesConfig = serde_json::from_value(raw)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("ルール設定の形式が不正です: {e}")))?;
    Ok((AdminRulesConfigRequest::Full(full), preserve))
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
    reset: bool,
    cycle: i64,
) -> Result<crate::board::GameRulesConfig, Response> {
    // 固定指定は値とモードを一組で照合する。旧データではモードが未保存の場合もある。
    let mut numeric_patch;
    let patch = if let Some(mode) = patch.changes.get("max_ticks_auto") {
        if reset || mode.as_bool() != Some(false) || !patch.base.contains_key("max_ticks") {
            return Err(api_err(StatusCode::BAD_REQUEST, "終了Tickの固定指定が不正です"));
        }
        let same_base = patch.base["max_ticks"] == cur_rules.max_ticks
            && patch.base.get("max_ticks_auto").and_then(|v| v.as_bool()) == cur_rules.max_ticks_auto;
        let target = patch.changes.get("max_ticks").unwrap_or(&patch.base["max_ticks"]);
        if !same_base && !(target == &serde_json::json!(cur_rules.max_ticks) && cur_rules.max_ticks_auto == Some(false)) {
            return Err(api_err_with_code(StatusCode::CONFLICT, "config_conflict",
                "終了Tickが別画面で変更されました。最新の設定を確認してください"));
        }
        numeric_patch = patch.clone();
        numeric_patch.changes.remove("max_ticks_auto");
        &numeric_patch
    } else {
        patch
    };
    // 旧クライアントの空パッチも受理する。新画面は数値差分なしでも編集元を送る。
    if let Some(base) = patch.base.get("max_ticks").filter(|_| reset) {
        let same_base = base == &serde_json::json!(cur_rules.max_ticks)
            && patch.base.get("max_ticks_auto").and_then(|v| v.as_bool()) == cur_rules.max_ticks_auto;
        let already_reset = cur_rules.is_max_ticks_auto_for_cycle(cycle)
            && cur_rules.max_ticks == crate::season::SeasonSchedule::from_rules(*cur_rules).max_ticks(cycle);
        if !same_base && !already_reset {
            return Err(api_err_with_code(
                StatusCode::CONFLICT,
                "config_conflict",
                "終了Tickが別画面で変更されました。最新の設定を確認してください",
            ));
        }
    }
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

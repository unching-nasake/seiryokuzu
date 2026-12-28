//! 個別停戦の条件提示（領土割譲・保護国化・保護国解除）のデータモデルと検証ロジック。

use crate::board::{normalize_and_validate_spans, Board, CessionEvaluation, MAX_CESSION_SPANS};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use std::collections::{HashMap, HashSet};

/// 1停戦案に含められる保護国解除条件の上限件数
pub const MAX_CEASEFIRE_RELEASE_TERMS: usize = 20;

/// 保護国化の地理的条件（直接隣接または同一海域の港連結）を満たさない場合のエラー文言
pub const PROTECTORATE_CONNECTIVITY_ERR: &str =
    "保護国化は領土が隣接しているか、同じ海域で港を通して繋がっている勢力同士のみ可能です";

/// 盤面上で宗主国と保護国候補が隣接または同一海域の発進港で繋がっているか検証する
pub fn check_protectorate_connectivity_on_board(
    board: &Board,
    suzerain: i64,
    protectorate: i64,
) -> Result<(), String> {
    let (Ok(suz_u16), Ok(prot_u16)) = (u16::try_from(suzerain), u16::try_from(protectorate)) else {
        return Err("保護国化の対象勢力が不正です".into());
    };
    if !board.are_factions_connected_by_land_or_port(suz_u16, prot_u16) {
        return Err(PROTECTORATE_CONNECTIVITY_ERR.into());
    }
    Ok(())
}

/// 停戦条件に含まれる全割譲スパンから、仮反映差分 `idx -> (to_fid, false)` を構築する
pub fn build_cession_overrides_from_terms(
    board: &Board,
    terms: &[CeasefireTerm],
) -> HashMap<usize, (u16, bool)> {
    let mut overrides: HashMap<usize, (u16, bool)> = HashMap::new();
    let w = board.width;
    let h = board.height;
    if w == 0 || h == 0 || board.cells.len() != w * h {
        return overrides;
    }
    for term in terms {
        let CeasefireTerm::Cession {
            from_faction_id,
            to_faction_id,
            spans,
            ..
        } = term
        else {
            continue;
        };
        let (Ok(from_u16), Ok(to_u16)) = (u16::try_from(*from_faction_id), u16::try_from(*to_faction_id))
        else {
            continue;
        };
        if from_u16 == 0 || to_u16 == 0 || from_u16 == to_u16 {
            continue;
        }
        for &[y, raw_x1, raw_x2] in spans {
            let y_us = y as usize;
            if y_us >= h {
                continue;
            }
            let (x1, x2) = if raw_x1 <= raw_x2 {
                (raw_x1 as usize, raw_x2 as usize)
            } else {
                (raw_x2 as usize, raw_x1 as usize)
            };
            let end_x = x2.min(w - 1);
            let row = y_us * w;
            for x in x1..=end_x {
                let idx = row + x;
                if !board.cells[idx].is_land() {
                    continue;
                }
                let eff_owner = overrides
                    .get(&idx)
                    .map_or(board.cells[idx].faction_id, |&(fid, _)| fid);
                if eff_owner == from_u16 {
                    // collect_cession_diffs と同様に割譲先のマスは非中核になる
                    overrides.insert(idx, (to_u16, false));
                }
            }
        }
    }
    overrides
}

/// セル差分 `overrides`（割譲の仮反映結果など）を適用した盤面上で
/// 宗主国と保護国候補が隣接または同一海域の発進港で繋がっているか検証する
pub fn check_protectorate_connectivity_with_overrides(
    board: &Board,
    suzerain: i64,
    protectorate: i64,
    overrides: &HashMap<usize, (u16, bool)>,
) -> Result<(), String> {
    let (Ok(suz_u16), Ok(prot_u16)) = (u16::try_from(suzerain), u16::try_from(protectorate)) else {
        return Err("保護国化の対象勢力が不正です".into());
    };
    if !board.are_factions_connected_by_land_or_port_with_overrides(suz_u16, prot_u16, overrides) {
        return Err(PROTECTORATE_CONNECTIVITY_ERR.into());
    }
    Ok(())
}

/// 停戦条件 JSON の内容に対する安定した版トークンを返す（明示的に条件なしなら空文字）
pub fn terms_version_token(terms_json: &str) -> String {
    let trimmed = terms_json.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return String::new();
    }
    let canonical = match parse_terms_json_strict(trimmed) {
        Ok(parsed) => {
            if parsed.is_empty() {
                return String::new();
            }
            serde_json::to_string(&parsed).unwrap_or_else(|_| trimmed.to_string())
        }
        // 未対応タグや壊れた非空 JSON でも空トークンにして「条件なし」と混同させない
        Err(_) => trimmed.to_string(),
    };
    // FNV-1a 64-bit でプロセスや再起動をまたいでも同じ内容なら同じトークンを返す
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canonical.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("v1:{hash:016x}")
}

/// 停戦提案・逆提案リクエストの条件入力
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CeasefireTermInput {
    Cession {
        from_faction_id: i64,
        to_faction_id: i64,
        spans: Vec<[u16; 3]>,
    },
    Protectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
    },
    ReleaseProtectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
    },
    DisbandAlliance { faction_id: i64, alliance_id: i64 },
    AllianceBan { faction_id: i64, ticks: u16 },
    PointTransfer {
        from_faction_id: i64,
        to_faction_id: i64,
        amount: i64,
    },
}

/// DB (`terms_json`) に永続化する停戦条件
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CeasefireTerm {
    Cession {
        from_faction_id: i64,
        to_faction_id: i64,
        spans: Vec<[u16; 3]>,
        cell_count: u32,
        core_count: u32,
        bbox: Option<[u16; 4]>,
    },
    Protectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
    },
    ReleaseProtectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protectorate_name: Option<String>,
    },
    DisbandAlliance { faction_id: i64, alliance_id: i64, alliance_name: String },
    AllianceBan { faction_id: i64, ticks: u16 },
    PointTransfer {
        from_faction_id: i64,
        to_faction_id: i64,
        amount: i64,
    },
}

/// `GET /api/diplomacy` 用の軽量サマリ（`spans` を除外）
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CeasefireTermSummary {
    Cession {
        from_faction_id: i64,
        to_faction_id: i64,
        cell_count: u32,
        core_count: u32,
        bbox: Option<[u16; 4]>,
    },
    Protectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
    },
    ReleaseProtectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        protectorate_name: Option<String>,
    },
    DisbandAlliance { faction_id: i64, alliance_id: i64, alliance_name: String },
    AllianceBan { faction_id: i64, ticks: u16 },
    PointTransfer {
        from_faction_id: i64,
        to_faction_id: i64,
        amount: i64,
    },
}

/// 詳細 API・マッププレビュー用のライブ評価結果付き条件
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CeasefireTermDetail {
    Cession {
        from_faction_id: i64,
        to_faction_id: i64,
        proposed_cell_count: u32,
        proposed_core_count: u32,
        spans: Vec<[u16; 3]>,
        active_spans: Vec<[u16; 3]>,
        lost_spans: Vec<[u16; 3]>,
        active_cell_count: u32,
        active_core_count: u32,
        lost_cell_count: u32,
        from_total_territory: u32,
        from_total_cores: u32,
        would_lose_all_on_partial: bool,
        would_lose_all_cores_on_partial: bool,
        not_adjacent_to_target: bool,
        bbox: Option<[u16; 4]>,
        fulfillable: bool,
        block_reason: Option<String>,
    },
    Protectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
        fulfillable: bool,
        block_reason: Option<String>,
    },
    ReleaseProtectorate {
        suzerain_faction_id: i64,
        protectorate_faction_id: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        protectorate_name: Option<String>,
        fulfillable: bool,
        block_reason: Option<String>,
    },
    DisbandAlliance { faction_id: i64, alliance_id: i64, alliance_name: String },
    AllianceBan { faction_id: i64, ticks: u16 },
    PointTransfer {
        from_faction_id: i64,
        to_faction_id: i64,
        amount: i64,
        current_points: i64,
        fulfillable: bool,
        block_reason: Option<String>,
    },
}

/// Tick 確定時に実際に適用された領土割譲ログ用情報
#[derive(Debug, Clone)]
pub struct AppliedCeasefireCession {
    pub from_faction_id: i64,
    pub to_faction_id: i64,
    pub ceded_spans: Vec<[u16; 3]>,
    pub ceded_cell_count: u32,
    pub ceded_core_count: u32,
}

/// Tick 確定時に解除する保護国関係
#[derive(Debug, Clone)]
pub struct AppliedCeasefireRelease {
    pub suzerain_faction_id: i64,
    pub protectorate_faction_id: i64,
    pub protectorate_name: String,
}

/// Tick 確定時に適用する勢力ポイント移譲（賠償・支払）
#[derive(Debug, Clone)]
pub struct AppliedCeasefirePointTransfer {
    pub from_faction_id: i64,
    pub to_faction_id: i64,
    pub amount: i64,
}

/// Tick パイプラインが事前計算し、`ceasefires::advance_at_tick_with_plans` へ渡す実行計画
#[derive(Debug, Clone)]
pub enum PlannedConditionalCeasefire {
    Execute {
        war_id: i64,
        sender: i64,
        recipient: i64,
        cessions: Vec<AppliedCeasefireCession>,
        releases: Vec<AppliedCeasefireRelease>,
        formed_protectorate: Option<(i64, i64)>,
        point_transfer: Vec<AppliedCeasefirePointTransfer>,
    },
    Failed {
        war_id: i64,
        sender: i64,
        recipient: i64,
        reason: String,
    },
}

impl PlannedConditionalCeasefire {
    pub fn war_id(&self) -> i64 {
        match self {
            Self::Execute { war_id, .. } | Self::Failed { war_id, .. } => *war_id,
        }
    }

    pub fn sender(&self) -> i64 {
        match self {
            Self::Execute { sender, .. } | Self::Failed { sender, .. } => *sender,
        }
    }

    pub fn recipient(&self) -> i64 {
        match self {
            Self::Execute { recipient, .. } | Self::Failed { recipient, .. } => *recipient,
        }
    }
}

/// 構造検証済み条件（盤面評価前）
#[derive(Debug, Clone)]
pub struct ValidatedTermInputs {
    pub disbands: Vec<(i64, i64)>,
    pub bans: Vec<(i64, u16)>,
    pub cessions: Vec<(i64, i64, Vec<[u16; 3]>)>,
    pub protectorate: Option<(i64, i64)>,
    pub releases: Vec<(i64, i64)>,
    pub point_transfer: Option<(i64, i64, i64)>,
}

/// `terms_json` を厳格にデコードする。
/// 空文字または `"[]"` のみ「明示的に条件なし」とし、未知タグや壊れた非空 JSON は `Err` を返す。
pub fn parse_terms_json_strict(raw: &str) -> Result<Vec<CeasefireTerm>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return Ok(Vec::new());
    }
    serde_json::from_str::<Vec<CeasefireTerm>>(trimmed)
        .map_err(|e| format!("停戦条件の解析に失敗しました（未対応の条件または不正なデータ）: {e}"))
}

/// 条件一覧を JSON 文字列へシリアライズする
pub fn serialize_terms(terms: &[CeasefireTerm]) -> Result<String, serde_json::Error> {
    if terms.is_empty() {
        return Ok("[]".to_string());
    }
    serde_json::to_string(terms)
}

/// `CeasefireTerm` 一覧から `spans` を除いた軽量サマリ一覧を生成する
pub fn summarize_terms(terms: &[CeasefireTerm]) -> Vec<CeasefireTermSummary> {
    terms
        .iter()
        .map(|t| match t {
            CeasefireTerm::Cession {
                from_faction_id,
                to_faction_id,
                cell_count,
                core_count,
                bbox,
                ..
            } => CeasefireTermSummary::Cession {
                from_faction_id: *from_faction_id,
                to_faction_id: *to_faction_id,
                cell_count: *cell_count,
                core_count: *core_count,
                bbox: *bbox,
            },
            CeasefireTerm::Protectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } => CeasefireTermSummary::Protectorate {
                suzerain_faction_id: *suzerain_faction_id,
                protectorate_faction_id: *protectorate_faction_id,
            },
            CeasefireTerm::ReleaseProtectorate {
                suzerain_faction_id,
                protectorate_faction_id,
                protectorate_name,
            } => CeasefireTermSummary::ReleaseProtectorate {
                suzerain_faction_id: *suzerain_faction_id,
                protectorate_faction_id: *protectorate_faction_id,
                protectorate_name: protectorate_name.clone(),
            },
            CeasefireTerm::DisbandAlliance { faction_id, alliance_id, alliance_name } =>
                CeasefireTermSummary::DisbandAlliance { faction_id: *faction_id, alliance_id: *alliance_id, alliance_name: alliance_name.clone() },
            CeasefireTerm::AllianceBan { faction_id, ticks } =>
                CeasefireTermSummary::AllianceBan { faction_id: *faction_id, ticks: *ticks },
            CeasefireTerm::PointTransfer {
                from_faction_id,
                to_faction_id,
                amount,
            } => CeasefireTermSummary::PointTransfer {
                from_faction_id: *from_faction_id,
                to_faction_id: *to_faction_id,
                amount: *amount,
            },
        })
        .collect()
}

/// 条件一覧を簡潔な日本語要約へ整形する（通知本文・WSイベント用）
#[cfg(test)]
pub fn format_terms_brief(terms: &[CeasefireTerm], names: &HashMap<i64, String>) -> String {
    format_terms_brief_with_unit(terms, names, crate::state::DEFAULT_POINT_UNIT)
}

/// 指定したポイント単位で条件一覧を簡潔な日本語要約へ整形する
pub fn format_terms_brief_with_unit(
    terms: &[CeasefireTerm],
    names: &HashMap<i64, String>,
    point_unit: &str,
) -> String {
    let fname = |fid: i64| -> String {
        names
            .get(&fid)
            .cloned()
            .unwrap_or_else(|| format!("勢力#{fid}"))
    };
    let mut parts = Vec::with_capacity(terms.len());
    for term in terms {
        match term {
            CeasefireTerm::DisbandAlliance { faction_id, alliance_name, .. } =>
                parts.push(format!("{}が同盟「{}」を解散", fname(*faction_id), alliance_name)),
            CeasefireTerm::AllianceBan { faction_id, ticks } =>
                parts.push(format!("{}の同盟加入・設立禁止（{} Tick）", fname(*faction_id), ticks)),
            CeasefireTerm::Cession {
                from_faction_id,
                to_faction_id,
                cell_count,
                ..
            } => {
                parts.push(format!(
                    "{}→{} {}マス割譲",
                    fname(*from_faction_id),
                    fname(*to_faction_id),
                    cell_count
                ));
            }
            CeasefireTerm::Protectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } => {
                parts.push(format!(
                    "{}が{}を保護国化",
                    fname(*suzerain_faction_id),
                    fname(*protectorate_faction_id)
                ));
            }
            CeasefireTerm::ReleaseProtectorate {
                protectorate_faction_id,
                protectorate_name,
                ..
            } => {
                let pname = protectorate_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| fname(*protectorate_faction_id));
                parts.push(format!("{}の保護解除", pname));
            }
            CeasefireTerm::PointTransfer {
                from_faction_id,
                to_faction_id,
                amount,
            } => {
                parts.push(format!(
                    "{}→{} {amount}{point_unit}",
                    fname(*from_faction_id),
                    fname(*to_faction_id)
                ));
            }
        }
    }
    parts.join("・")
}

/// 停戦条件入力の構造・当事国・重複・スパン合計上限を検証して正規化する
pub fn validate_terms_structure(
    from_fid: i64,
    to_fid: i64,
    inputs: &[CeasefireTermInput],
    board_width: usize,
    board_height: usize,
) -> Result<ValidatedTermInputs, String> {
    let is_party_pair = |a: i64, b: i64| {
        (a == from_fid && b == to_fid) || (a == to_fid && b == from_fid)
    };
    let mut cessions: Vec<(i64, i64, Vec<[u16; 3]>)> = Vec::new();
    let mut cession_dirs: HashSet<(i64, i64)> = HashSet::new();
    let mut protectorate: Option<(i64, i64)> = None;
    let mut releases: Vec<(i64, i64)> = Vec::new();
    let mut release_set: HashSet<(i64, i64)> = HashSet::new();
    let mut point_transfer: Option<(i64, i64, i64)> = None;
    let mut disbands = Vec::new();
    let mut bans = Vec::new();
    let mut total_spans: usize = 0;

    for input in inputs {
        match input {
            CeasefireTermInput::Cession {
                from_faction_id,
                to_faction_id,
                spans,
            } => {
                if !is_party_pair(*from_faction_id, *to_faction_id) {
                    return Err("領土割譲条件は交戦当事国同士でのみ指定できます".into());
                }
                if !cession_dirs.insert((*from_faction_id, *to_faction_id)) {
                    return Err("同一方向の領土割譲条件は1件までしか指定できません".into());
                }
                let normalized = normalize_and_validate_spans(spans, board_width, board_height)?;
                if normalized.is_empty() {
                    return Err("領土割譲条件の範囲を選択してください".into());
                }
                total_spans = total_spans.saturating_add(normalized.len());
                if total_spans > MAX_CESSION_SPANS {
                    return Err(format!(
                        "停戦条件の割譲スパン数合計が上限（{}件）を超えています",
                        MAX_CESSION_SPANS
                    ));
                }
                cessions.push((*from_faction_id, *to_faction_id, normalized));
            }
            CeasefireTermInput::Protectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } => {
                if !is_party_pair(*suzerain_faction_id, *protectorate_faction_id) {
                    return Err("保護国化条件は交戦当事国同士でのみ指定できます".into());
                }
                if protectorate.is_some() {
                    return Err("保護国化条件は1停戦案につき1件まで指定できます".into());
                }
                protectorate = Some((*suzerain_faction_id, *protectorate_faction_id));
            }
            CeasefireTermInput::ReleaseProtectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } => {
                if *suzerain_faction_id != from_fid && *suzerain_faction_id != to_fid {
                    return Err("保護国解除条件の宗主国は交戦当事国のいずれかを指定してください".into());
                }
                if *protectorate_faction_id <= 0 || *protectorate_faction_id == *suzerain_faction_id {
                    return Err("保護国解除条件の対象勢力が不正です".into());
                }
                if !release_set.insert((*suzerain_faction_id, *protectorate_faction_id)) {
                    return Err("同一の保護国解除条件が重複しています".into());
                }
                if releases.len() >= MAX_CEASEFIRE_RELEASE_TERMS {
                    return Err(format!(
                        "保護国解除条件は1停戦案につき最大{}件まで指定できます",
                        MAX_CEASEFIRE_RELEASE_TERMS
                    ));
                }
                releases.push((*suzerain_faction_id, *protectorate_faction_id));
            }
            CeasefireTermInput::DisbandAlliance { faction_id, alliance_id } => {
                if ![from_fid, to_fid].contains(faction_id) || *alliance_id <= 0
                    || disbands.iter().any(|(fid, _)| fid == faction_id) {
                    return Err("同盟解散は各交戦当事国に1件まで指定できます".into());
                }
                disbands.push((*faction_id, *alliance_id));
            }
            CeasefireTermInput::AllianceBan { faction_id, ticks } => {
                if ![from_fid, to_fid].contains(faction_id) || !(1..=1000).contains(ticks)
                    || bans.iter().any(|(fid, _)| fid == faction_id) {
                    return Err("同盟加入禁止は各交戦当事国に1件まで、1〜1000 Tickで指定できます".into());
                }
                bans.push((*faction_id, *ticks));
            }
            CeasefireTermInput::PointTransfer {
                from_faction_id,
                to_faction_id,
                amount,
            } => {
                if !is_party_pair(*from_faction_id, *to_faction_id) {
                    return Err("ポイント移譲条件は交戦当事国同士でのみ指定できます".into());
                }
                if *amount <= 0 {
                    return Err("ポイント移譲額は1以上で指定してください".into());
                }
                if point_transfer.is_some() {
                    return Err("ポイント移譲条件は1停戦案につき1件まで指定できます".into());
                }
                point_transfer = Some((*from_faction_id, *to_faction_id, *amount));
            }
        }
    }

    Ok(ValidatedTermInputs {
        disbands,
        bans,
        cessions,
        protectorate,
        releases,
        point_transfer,
    })
}

/// 盤面上の割譲条件評価結果
pub struct CessionTermEval {
    pub eval: CessionEvaluation,
    pub would_lose_all_on_partial: bool,
    pub would_lose_all_cores_on_partial: bool,
    pub not_adjacent_to_target: bool,
    pub already_owned_by_target: bool,
    pub block_reason: Option<String>,
}

#[cfg(test)]
thread_local! { static RECHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[test]
fn expired_cession_skips_already_owned_scan_on_approval() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for cell in &mut board.cells[..100_000] { cell.faction_id = 2; cell.layers = 1; }
    let spans: Vec<_> = (0..100).map(|y| [y, 0, 999]).collect();
    RECHECKS.set(0);
    let eval = evaluate_cession_term_on_board(&board, 1, 2, &spans, false, false);
    assert_eq!(eval.block_reason.as_deref(), Some("割譲対象の領土が残っていません"));
    assert_eq!(RECHECKS.get(), 0);
    let scheduled = evaluate_cession_term_on_board(&board, 1, 2, &spans, false, true);
    assert!(scheduled.already_owned_by_target && scheduled.block_reason.is_none());
    assert_eq!(RECHECKS.get(), 100_000);
}

/// 指定スパン内の全陸地マスがすでに受取勢力所有になっているか判定する
fn is_all_land_in_spans_owned_by(board: &Board, spans: &[[u16; 3]], target_fid: u16) -> bool {
    let w = board.width;
    let h = board.height;
    let mut saw_land = false;
    for &[y, raw_x1, raw_x2] in spans {
        let uy = y as usize;
        if uy >= h {
            continue;
        }
        let (x1, x2) = if raw_x1 <= raw_x2 {
            (raw_x1 as usize, raw_x2 as usize)
        } else {
            (raw_x2 as usize, raw_x1 as usize)
        };
        if x2 >= w {
            continue;
        }
        let row = uy * w;
        for x in x1..=x2 {
            #[cfg(test)]
            RECHECKS.set(RECHECKS.get() + 1);
            let c = board.cells[row + x];
            if !c.is_land() {
                continue;
            }
            saw_land = true;
            if c.faction_id != target_fid {
                return false;
            }
        }
    }
    saw_land
}

/// 各方向が単独で成立しても、複数国への合計で中核や領土を失う案は拒否する。
pub fn check_total_cessions(
    totals: &mut HashMap<i64, (u64, u64)>, donor: i64, result: &mut CessionTermEval,
) {
    if result.block_reason.is_some() || result.already_owned_by_target { return; }
    let eval = &result.eval;
    let (cells, cores) = totals.entry(donor).or_default();
    *cells += u64::from(eval.active_cell_count);
    *cores += u64::from(eval.active_core_count);
    if *cells >= u64::from(eval.from_total_territory) || *cores >= u64::from(eval.from_total_cores) {
        result.block_reason = Some("割譲の合計で領土または中核をすべて失うため成立しません".into());
    }
}

/// 盤面に対して停戦条件の1方向の割譲（部分割譲限定）を評価する
pub fn evaluate_cession_term_on_board(
    board: &Board,
    from_u16: u16,
    to_u16: u16,
    spans: &[[u16; 3]],
    collect_lost: bool,
    allow_already_owned_noop: bool,
) -> CessionTermEval {
    let eval = if collect_lost {
        board.evaluate_cession_proposal(from_u16, "partial", spans)
    } else {
        board.evaluate_cession_proposal_active_only(from_u16, "partial", spans)
    };
    let already_owned_by_target =
        (collect_lost || allow_already_owned_noop) && eval.active_cell_count == 0
            && is_all_land_in_spans_owned_by(board, spans, to_u16);
    if allow_already_owned_noop && already_owned_by_target {
        return CessionTermEval {
            eval,
            would_lose_all_on_partial: false,
            would_lose_all_cores_on_partial: false,
            not_adjacent_to_target: false,
            already_owned_by_target: true,
            block_reason: None,
        };
    }
    let would_lose_all_on_partial =
        eval.active_cell_count > 0 && eval.active_cell_count >= eval.from_total_territory;
    let would_lose_all_cores_on_partial =
        eval.active_cell_count > 0 && eval.active_core_count >= eval.from_total_cores;
    let not_adjacent_to_target =
        eval.active_cell_count > 0
            && (collect_lost || allow_already_owned_noop
                || !(would_lose_all_on_partial || would_lose_all_cores_on_partial))
            && !board.is_spans_adjacent_to_faction(&eval.active_spans, to_u16);
    let block_reason = if eval.from_total_territory == 0 || eval.active_cell_count == 0 {
        Some("割譲対象の領土が残っていません".into())
    } else if would_lose_all_on_partial {
        Some("停戦条件の割譲では全領土を失うため指定できません（最低1マス残してください）".into())
    } else if would_lose_all_cores_on_partial {
        Some("停戦条件の割譲では中核マスをすべて失うため指定できません（最低1マスの中核を残してください）".into())
    } else if not_adjacent_to_target {
        Some("割譲対象の領土が受取勢力と隣接または同一海域の沿岸で接続されていません".into())
    } else {
        None
    };
    CessionTermEval {
        eval,
        would_lose_all_on_partial,
        would_lose_all_cores_on_partial,
        not_adjacent_to_target,
        already_owned_by_target,
        block_reason,
    }
}

/// 保護国解除条件の DB 検証（現存する関係であることを確認し保護国名を返す）
pub async fn validate_release_terms_in_db(
    conn: &mut SqliteConnection,
    season_id: i64,
    releases: &[(i64, i64)],
) -> Result<Vec<(i64, i64, String)>, Result<String, sqlx::Error>> {
    let mut out = Vec::with_capacity(releases.len());
    for &(suz, prot) in releases {
        let row: Option<(i64, String)> = sqlx::query_as(
            "SELECT p.id, f.name
             FROM protectorates p
             JOIN factions f ON f.id = p.protectorate_faction_id AND f.season_id = p.season_id
             WHERE p.season_id = ?1 AND p.suzerain_faction_id = ?2 AND p.protectorate_faction_id = ?3",
        )
        .bind(season_id)
        .bind(suz)
        .bind(prot)
        .fetch_optional(&mut *conn)
        .await
        .map_err(Err)?;
        let Some((_rel_id, name)) = row else {
            return Err(Ok("解除対象の保護国関係が存在しません".into()));
        };
        out.push((suz, prot, name));
    }
    Ok(out)
}

/// 同一条約内の割譲条件から勢力別の `(territory_delta, core_delta)` を算出する
pub fn cession_stat_deltas_from_terms(terms: &[CeasefireTerm]) -> HashMap<i64, (i64, i64)> {
    let mut deltas: HashMap<i64, (i64, i64)> = HashMap::new();
    for term in terms {
        if let CeasefireTerm::Cession {
            from_faction_id,
            to_faction_id,
            cell_count,
            core_count,
            ..
        } = term
        {
            if *cell_count > 0 {
                let from_e = deltas.entry(*from_faction_id).or_insert((0, 0));
                from_e.0 -= i64::from(*cell_count);
                from_e.1 -= i64::from(*core_count);
                let to_e = deltas.entry(*to_faction_id).or_insert((0, 0));
                to_e.0 += i64::from(*cell_count);
            }
        }
    }
    deltas
}

/// 現盤面で実際に譲渡できるマス数・中核数から、勢力別の `(territory_delta, core_delta)` を算出する
#[cfg(test)]
pub fn cession_stat_deltas_on_board(
    board: &Board,
    terms: &[CeasefireTerm],
    is_scheduled: bool,
) -> HashMap<i64, (i64, i64)> {
    let mut deltas: HashMap<i64, (i64, i64)> = HashMap::new();
    for term in terms {
        if let CeasefireTerm::Cession {
            from_faction_id,
            to_faction_id,
            spans,
            ..
        } = term
        {
            let (Ok(from_u16), Ok(to_u16)) =
                (u16::try_from(*from_faction_id), u16::try_from(*to_faction_id))
            else {
                continue;
            };
            let eval_res =
                evaluate_cession_term_on_board(board, from_u16, to_u16, spans, false, is_scheduled);
            if eval_res.block_reason.is_some() || eval_res.already_owned_by_target {
                continue;
            }
            let cells = i64::from(eval_res.eval.active_cell_count);
            if cells > 0 {
                let cores = i64::from(eval_res.eval.active_core_count);
                let from_e = deltas.entry(*from_faction_id).or_insert((0, 0));
                from_e.0 -= cells;
                from_e.1 -= cores;
                let to_e = deltas.entry(*to_faction_id).or_insert((0, 0));
                to_e.0 += cells;
            }
        }
    }
    deltas
}

/// 承認前は代表組の全戦線、署名後はそのうち署名した戦線だけを除く。
#[derive(Clone, Copy, Default)]
pub struct JointScope<'a> {
    pub war: i64,
    pub signed: Option<&'a str>,
}

pub async fn validate_protectorate_term_in_db_with_deltas(
    conn: &mut SqliteConnection,
    season_id: i64,
    suzerain: i64,
    protectorate: i64,
    released_pairs: &HashSet<(i64, i64)>,
    max_subjects: u16,
    suzerain_rank_limit: u16,
    ticks_until_effective: i64,
    stat_deltas: Option<&HashMap<i64, (i64, i64)>>,
    terms: &[CeasefireTerm],
    scope: JointScope<'_>,
) -> Result<(), Result<String, sqlx::Error>> {
    if suzerain <= 0 || protectorate <= 0 || suzerain == protectorate {
        return Err(Ok("保護国化の対象勢力が不正です".into()));
    }
    let suz_stats: Option<(i64, i64)> = sqlx::query_as(
        "SELECT territory_count, core_count FROM factions
         WHERE season_id = ?1 AND id = ?2 AND is_extinct = 0",
    )
    .bind(season_id)
    .bind(suzerain)
    .fetch_optional(&mut *conn)
    .await
    .map_err(Err)?;
    let prot_stats: Option<(i64, i64)> = sqlx::query_as(
        "SELECT territory_count, core_count FROM factions
         WHERE season_id = ?1 AND id = ?2 AND is_extinct = 0",
    )
    .bind(season_id)
    .bind(protectorate)
    .fetch_optional(&mut *conn)
    .await
    .map_err(Err)?;
    let (Some((mut suz_terr, mut suz_core)), Some((mut prot_terr, mut prot_core))) =
        (suz_stats, prot_stats)
    else {
        return Err(Ok("保護国化の対象勢力が見つかりません".into()));
    };
    if let Some(deltas) = stat_deltas {
        if let Some(&(dt, dc)) = deltas.get(&suzerain) {
            suz_terr = (suz_terr + dt).max(0);
            suz_core = (suz_core + dc).max(0);
        }
        if let Some(&(dt, dc)) = deltas.get(&protectorate) {
            prot_terr = (prot_terr + dt).max(0);
            prot_core = (prot_core + dc).max(0);
        }
    }

    // 宗主国のリアルタイムランキング順位上限チェック（0 は無制限）
    if suzerain_rank_limit > 0 {
        let in_top_ranks: bool = if let Some(deltas) = stat_deltas.filter(|d| !d.is_empty()) {
            let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
                "SELECT id, territory_count, core_count FROM factions
                 WHERE season_id = ?1 AND is_extinct = 0",
            )
            .bind(season_id)
            .fetch_all(&mut *conn)
            .await
            .map_err(Err)?;
            let suz_key = (suz_terr, suz_core, std::cmp::Reverse(suzerain));
            let mut higher_count = 0usize;
            for (fid, mut t, mut c) in rows {
                if fid == suzerain {
                    continue;
                }
                if let Some(&(dt, dc)) = deltas.get(&fid) {
                    t = (t + dt).max(0);
                    c = (c + dc).max(0);
                }
                if (t, c, std::cmp::Reverse(fid)) > suz_key {
                    higher_count += 1;
                }
            }
            higher_count < usize::from(suzerain_rank_limit)
        } else {
            sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM (
                        SELECT id FROM factions
                        WHERE season_id = ?1 AND is_extinct = 0
                        ORDER BY territory_count DESC, core_count DESC, id ASC
                        LIMIT ?2
                    ) WHERE id = ?3
                )",
            )
            .bind(season_id)
            .bind(i64::from(suzerain_rank_limit))
            .bind(suzerain)
            .fetch_one(&mut *conn)
            .await
            .map_err(Err)?
        };
        if !in_top_ranks {
            return Err(Ok(format!(
                "保護国を持てるのはランキング上位 {suzerain_rank_limit} 勢力のみです"
            )));
        }
    }

    // 宗主国は保護国よりリアルタイムランキング上位であること（順位上限 0 のときも常時適用）
    let suzerain_ranks_higher = (suz_terr, suz_core, std::cmp::Reverse(suzerain))
        > (prot_terr, prot_core, std::cmp::Reverse(protectorate));
    if !suzerain_ranks_higher {
        return Err(Ok(
            "宗主国は保護国よりランキング上位である必要があります".into(),
        ));
    }

    // この条約で解散できる同盟だけを加盟・同盟交戦の判定から除外する。
    let mut dissolved = Vec::new();
    for term in terms {
        if let CeasefireTerm::DisbandAlliance { faction_id, alliance_id, .. } = term {
            if led_alliance(conn, season_id, *faction_id, *alliance_id).await.map_err(Err)?.is_some() {
                dissolved.push(*alliance_id);
            }
        }
    }
    let dissolved = serde_json::json!(dissolved).to_string();
    let prot_in_alliance: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM alliance_members WHERE season_id = ?1 AND faction_id = ?2
         AND alliance_id NOT IN (SELECT value FROM json_each(?3)))",
    )
    .bind(season_id)
    .bind(protectorate).bind(&dissolved)
    .fetch_one(&mut *conn)
    .await
    .map_err(Err)?;
    if prot_in_alliance {
        return Err(Ok("同盟に加盟している勢力は保護国にできません".into()));
    }

    // 既存保護国関係をすべて読み（両端生存の有効関係のみ）、同一条約内の解除分を除外して多段保護・上限を検査する
    let rels: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT p.suzerain_faction_id, p.protectorate_faction_id
         FROM protectorates p
         JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
         JOIN factions fp ON fp.season_id = p.season_id AND fp.id = p.protectorate_faction_id AND fp.is_extinct = 0
         WHERE p.season_id = ?1",
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(Err)?;

    let mut suz_subject_count = 0i64;
    for (rel_suz, rel_prot) in rels {
        if released_pairs.contains(&(rel_suz, rel_prot)) {
            continue;
        }
        if rel_prot == protectorate {
            return Err(Ok("対象勢力は既に他国の保護国です".into()));
        }
        if rel_suz == protectorate {
            return Err(Ok(
                "他国の宗主国となっている勢力は保護国にできません（先に保護国解除条件を追加してください）"
                    .into(),
            ));
        }
        if rel_prot == suzerain {
            return Err(Ok("保護国となっている勢力は他国の宗主国になれません".into()));
        }
        if rel_suz == suzerain {
            suz_subject_count += 1;
        }
    }

    if max_subjects > 0 && suz_subject_count >= i64::from(max_subjects) {
        return Err(Ok(format!(
            "宗主国の保護国保有上限（{}勢力）に達しています（先に保護国解除条件を追加してください）",
            max_subjects
        )));
    }

    // クールダウンは発効Tick時点で満了していれば許容する
    let wait_limit = ticks_until_effective.max(0);
    for (check_fid, label) in [(suzerain, "宗主国"), (protectorate, "保護国")] {
        let cd: Option<i64> = sqlx::query_scalar(
            "SELECT remaining_ticks FROM protectorate_cooldowns
             WHERE season_id = ?1 AND faction_id = ?2 AND remaining_ticks > 0",
        )
        .bind(season_id)
        .bind(check_fid)
        .fetch_optional(&mut *conn)
        .await
        .map_err(Err)?;
        if let Some(ticks) = cd {
            if ticks > wait_limit {
                return Err(Ok(format!(
                    "{label}は停戦発効時点で保護国再締結待機中です（残り {ticks} Tick / 発効まで {wait_limit} Tick）"
                )));
            }
        }
    }

    // 当事国同士の戦争は発効時に終了するため除外し、宗主国の同盟国との交戦のみ拒否する
    let ally_war: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM diplomacy_wars w
            JOIN alliance_members m1 ON m1.season_id = w.season_id AND m1.faction_id = ?2
            JOIN alliance_members m2 ON m2.alliance_id = m1.alliance_id AND m2.faction_id != ?2
            WHERE w.season_id = ?1
              AND m1.alliance_id NOT IN (SELECT value FROM json_each(?6))
              AND w.faction_a = min(m2.faction_id, ?3)
              AND w.faction_b = max(m2.faction_id, ?3)
              AND NOT EXISTS (SELECT 1 FROM war_joint j
                WHERE j.war_id=?4 AND w.war_id=j.war_id
                  AND (j.faction_a,j.faction_b)=(w.faction_a,w.faction_b)
                  AND (j.rep_a IN (?2,?3) AND j.rep_b IN (?2,?3)
                    OR EXISTS(SELECT 1 FROM war_joint k WHERE k.war_id=j.war_id
                      AND k.faction_a=min(?2,?3) AND k.faction_b=max(?2,?3)
                      AND k.rep_a IN (j.rep_a,j.rep_b) AND k.rep_b IN (j.rep_a,j.rep_b)))
                  AND (?5 IS NULL OR (j.faction_a,j.faction_b) IN
                    (SELECT value->>0,value->>1 FROM json_each(?5))))
        )",
    )
    .bind(season_id)
    .bind(suzerain)
    .bind(protectorate).bind(scope.war).bind(scope.signed).bind(&dissolved)
    .fetch_one(&mut *conn)
    .await
    .map_err(Err)?;
    if ally_war {
        return Err(Ok(
            "宗主国の同盟国と交戦中の勢力は保護国にできません".into(),
        ));
    }

    Ok(())
}

/// 事前計算済みの現盤面割譲差分を受け取って保護国解除・保護国化条件を検証する
pub async fn validate_protectorate_terms_for_schedule_with_deltas(
    conn: &mut SqliteConnection,
    season_id: i64,
    terms: &[CeasefireTerm],
    max_subjects: u16,
    suzerain_rank_limit: u16,
    ticks_until_effective: i64,
    precomputed_deltas: Option<&HashMap<i64, (i64, i64)>>,
    scope: JointScope<'_>,
) -> Result<(), Result<String, sqlx::Error>> {
    let mut released_pairs: HashSet<(i64, i64)> = HashSet::new();
    let mut release_list: Vec<(i64, i64)> = Vec::new();
    let mut prot_pair: Option<(i64, i64)> = None;
    for t in terms {
        match t {
            CeasefireTerm::ReleaseProtectorate {
                suzerain_faction_id,
                protectorate_faction_id,
                ..
            } => {
                released_pairs.insert((*suzerain_faction_id, *protectorate_faction_id));
                release_list.push((*suzerain_faction_id, *protectorate_faction_id));
            }
            CeasefireTerm::Protectorate {
                suzerain_faction_id,
                protectorate_faction_id,
            } => {
                prot_pair = Some((*suzerain_faction_id, *protectorate_faction_id));
            }
            CeasefireTerm::DisbandAlliance { faction_id, alliance_id, .. } => {
                if led_alliance(conn, season_id, *faction_id, *alliance_id).await.map_err(Err)?.is_none() {
                    return Err(Ok(DISBAND_INVALID.into()));
                }
            }
            CeasefireTerm::AllianceBan { .. } | CeasefireTerm::Cession { .. } | CeasefireTerm::PointTransfer { .. } => {}
        }
    }
    if !release_list.is_empty() {
        validate_release_terms_in_db(conn, season_id, &release_list).await?;
    }
    if let Some((suz, prot)) = prot_pair {
        let computed;
        let deltas_ref = match precomputed_deltas {
            Some(d) => (!d.is_empty()).then_some(d),
            None => {
                computed = cession_stat_deltas_from_terms(terms);
                (!computed.is_empty()).then_some(&computed)
            }
        };
        validate_protectorate_term_in_db_with_deltas(
            conn,
            season_id,
            suz,
            prot,
            &released_pairs,
            max_subjects,
            suzerain_rank_limit,
            ticks_until_effective,
            deltas_ref, terms, scope,
        )
        .await?;
    }
    Ok(())
}

/// Tick 事前シミュレーション用のメモリ上外交状態（DB 書き込みロック外で高速評価する）
pub struct ProtectorateSimState {
    pub alive_factions: HashSet<i64>,
    pub faction_stats: HashMap<i64, (i64, i64)>,
    pub alliance_of: HashMap<i64, i64>,
    pub protectorates: HashSet<(i64, i64)>,
    pub protectorate_names: HashMap<(i64, i64), String>,
    pub active_wars: HashSet<(i64, i64)>,
    pub cooldowns: HashMap<i64, i64>,
}

impl ProtectorateSimState {
    /// 現在の作業外交状態に対して 1 条約分の保護国解除・保護国化条件を検証する
    pub fn check_protectorate_terms(
        &self,
        releases: &[(i64, i64, Option<String>)],
        formed: Option<(i64, i64)>,
        disbands: &[(i64, i64)],
        ending: &[(i64, i64)],
        max_subjects: u16,
        suzerain_rank_limit: u16,
    ) -> Result<Vec<AppliedCeasefireRelease>, String> {
        let mut applied_releases = Vec::new();
        let mut released_set = HashSet::new();
        for (suz, prot, saved_name) in releases {
            if self.protectorates.contains(&(*suz, *prot)) {
                released_set.insert((*suz, *prot));
                let name = self
                    .protectorate_names
                    .get(&(*suz, *prot))
                    .cloned()
                    .or_else(|| saved_name.clone())
                    .unwrap_or_else(|| format!("勢力#{prot}"));
                applied_releases.push(AppliedCeasefireRelease {
                    suzerain_faction_id: *suz,
                    protectorate_faction_id: *prot,
                    protectorate_name: name,
                });
            }
            // 発効時点で既に関係が存在しない場合は履行済み（no-op）扱い
        }

        if let Some((suz, prot)) = formed {
            // 既にその宗主国の保護国であれば履行済み（no-op）扱い
            if self.protectorates.contains(&(suz, prot)) {
                return Ok(applied_releases);
            }
            if !self.alive_factions.contains(&suz) || !self.alive_factions.contains(&prot) {
                return Err("保護国化の対象勢力がすでに存在しません".into());
            }
            let (suz_terr, suz_core) = self.faction_stats.get(&suz).copied().unwrap_or((0, 0));
            let (prot_terr, prot_core) = self.faction_stats.get(&prot).copied().unwrap_or((0, 0));
            let suz_key = (suz_terr, suz_core, std::cmp::Reverse(suz));
            let prot_key = (prot_terr, prot_core, std::cmp::Reverse(prot));
            if suzerain_rank_limit > 0 {
                let mut higher_count = 0usize;
                for &fid in &self.alive_factions {
                    if fid == suz {
                        continue;
                    }
                    let (t, c) = self.faction_stats.get(&fid).copied().unwrap_or((0, 0));
                    if (t, c, std::cmp::Reverse(fid)) > suz_key {
                        higher_count += 1;
                    }
                }
                if higher_count >= usize::from(suzerain_rank_limit) {
                    return Err(format!(
                        "保護国を持てるのはランキング上位 {suzerain_rank_limit} 勢力のみです"
                    ));
                }
            }
            if suz_key <= prot_key {
                return Err("宗主国は保護国よりランキング上位である必要があります".into());
            }
            let membership = |fid| self.alliance_of.get(&fid)
                .filter(|aid| !disbands.iter().any(|(_, id)| id == *aid));
            if membership(prot).is_some() {
                return Err("保護国化の対象勢力が同盟に加盟しているため条件不成立です".into());
            }
            let mut subject_count = 0usize;
            for &(rs, rp) in &self.protectorates {
                if released_set.contains(&(rs, rp)) {
                    continue;
                }
                if rp == prot {
                    return Err("対象勢力が既に他国の保護国であるため条件不成立です".into());
                }
                if rs == prot {
                    return Err("対象勢力が他国の宗主国であるため条件不成立です".into());
                }
                if rp == suz {
                    return Err("宗主国予定勢力が他国の保護国であるため条件不成立です".into());
                }
                if rs == suz {
                    subject_count += 1;
                }
            }
            if max_subjects > 0 && subject_count >= usize::from(max_subjects) {
                return Err(format!(
                    "宗主国の保護国保有上限（{}勢力）を超過するため条件不成立です",
                    max_subjects
                ));
            }
            // advance_tick_cooldowns_and_logs_in_tx 後のクールダウンは 1 減算済みとして扱う
            if self.cooldowns.get(&suz).copied().unwrap_or(0) > 0 {
                return Err("宗主国予定勢力が保護国再締結待機中のため条件不成立です".into());
            }
            if self.cooldowns.get(&prot).copied().unwrap_or(0) > 0 {
                return Err("保護国予定勢力が保護国再締結待機中のため条件不成立です".into());
            }
            if let Some(&suz_alliance) = membership(suz) {
                for &(wa, wb) in &self.active_wars {
                    let other = if wa == prot {
                        wb
                    } else if wb == prot {
                        wa
                    } else {
                        continue;
                    };
                    if ending.contains(&(wa, wb)) { continue; }
                    if other != suz && self.alliance_of.get(&other) == Some(&suz_alliance) {
                        return Err("宗主国の同盟国と交戦中のため保護国化できません".into());
                    }
                }
            }
        }
        Ok(applied_releases)
    }

    /// 確定した 1 条約分の外交状態変化を作業状態へ反映する（同一 Tick の後続条約が参照する）
    pub fn apply_committed_terms(
        &mut self,
        pairs: &[(i64, i64)],
        releases: &[AppliedCeasefireRelease],
        formed: Option<(i64, i64)>,
        rejoin_cooldown_ticks: u16,
    ) {
        for pair in pairs { self.active_wars.remove(pair); }
        let mut released_suzerains = Vec::new();
        for rel in releases {
            if self
                .protectorates
                .remove(&(rel.suzerain_faction_id, rel.protectorate_faction_id))
            {
                self.protectorate_names
                    .remove(&(rel.suzerain_faction_id, rel.protectorate_faction_id));
                released_suzerains.push(rel.suzerain_faction_id);
            }
        }
        if let Some((suz, prot)) = formed {
            self.protectorates.insert((suz, prot));
        }
        if rejoin_cooldown_ticks > 0 {
            for suz in released_suzerains {
                self.cooldowns
                    .insert(suz, i64::from(rejoin_cooldown_ticks));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cession_stat_deltas_on_board_uses_live_transferable_cells() {
        let mut board = Board::from_terrain(100, 100, &vec![1; 10000]);
        // S(1): (0,0)..(5,0) (6 cells, core at (0,0))
        // P(2): (6,0) (1 cell, core at (6,0))
        // Third party C(3): took (2,0) and (3,0) which were originally in the 4-cell cession span (2,0)..(5,0)
        let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, core: bool| {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = fid as u8;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(core);
        };
        for x in 0..6 {
            set_cell(&mut board, x, 0, 1, x == 0);
        }
        set_cell(&mut board, 6, 0, 2, true);

        // 第三国 C(3) が対象4マスのうち2マス (2,0), (3,0) を奪取
        for x in [2usize, 3usize] {
            set_cell(&mut board, x, 0, 3, false);
        }
        let board = Board::from_cells(100, 100, board.cells);

        // 提案時には cell_count=4 と記録されていた割譲条件
        let terms = vec![CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[0, 2, 5]],
            cell_count: 4,
            core_count: 0,
            bbox: Some([2, 0, 5, 0]),
        }];

        // 旧計算では -4 / +4 だが、現盤面では譲渡可能な 2 マスのみ (-2 / +2) になる
        let stale = cession_stat_deltas_from_terms(&terms);
        assert_eq!(stale.get(&1), Some(&(-4, 0)));
        assert_eq!(stale.get(&2), Some(&(4, 0)));

        let live = cession_stat_deltas_on_board(&board, &terms, false);
        assert_eq!(live.get(&1), Some(&(-2, 0)));
        assert_eq!(live.get(&2), Some(&(2, 0)));
    }
}

pub const DISBAND_INVALID: &str = "解散対象の同盟が存在しないか、対象勢力が盟主ではありません";

pub async fn led_alliance(
    conn: &mut SqliteConnection, season: i64, fid: i64, aid: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT name FROM alliances WHERE season_id=?1 AND id=?2 AND ?3=(
            SELECT faction_id FROM live_alliance_members WHERE season_id=?1 AND alliance_id=?2
            ORDER BY designated DESC,id LIMIT 1)",
    ).bind(season).bind(aid).bind(fid).fetch_optional(conn).await
}

/// 同一条約内で受け取る金額は支払い原資に含めない。
pub(crate) fn payment_totals(payments: &[(i64,i64,i64)]) -> HashMap<i64,i128> {
    let mut totals = HashMap::new();
    for &(payer, _, amount) in payments {
        *totals.entry(payer).or_default() += i128::from(amount);
    }
    totals
}

#[test]
fn conference_payment_totals_do_not_net_incoming() {
    assert_eq!(payment_totals(&[(4,1,40),(4,3,40),(3,4,60)])[&4],80);
}

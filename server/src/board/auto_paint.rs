use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// 自動塗りの対象矩形最大数
pub const MAX_AUTO_PAINT_RECTS: usize = 32;
/// 自動塗りの個別マス最大数
pub const MAX_AUTO_PAINT_CELLS: usize = 2000;
/// 自動塗りの矩形範囲合計面積上限
pub const MAX_AUTO_PAINT_TOTAL_CELLS: usize = 50_000;
/// 自動塗りの消費割合選択肢（25%/50%/75%/100%）
pub const AUTO_PAINT_PCT_STEPS: [i64; 4] = [25, 50, 75, 100];
/// 自動塗りの温存AP設定上限
pub const MAX_AUTO_PAINT_RESERVE_AP: i64 = 9_999;

/// 自動塗りのAP消費方式
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoPaintApMode {
    #[default]
    Ratio,
    Reserve,
}

impl AutoPaintApMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ratio => "ratio",
            Self::Reserve => "reserve",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "reserve" => Self::Reserve,
            _ => Self::Ratio,
        }
    }
}

/// 消費割合が4段階のいずれかに一致するか検証する
pub fn is_valid_auto_paint_pct(pct: i64) -> bool {
    AUTO_PAINT_PCT_STEPS.contains(&pct)
}

/// 任意の整数を最も近い4段階（25 / 50 / 75 / 100）へ丸める
pub fn normalize_auto_paint_pct(pct: i64) -> i64 {
    if pct <= 37 {
        25
    } else if pct <= 62 {
        50
    } else if pct <= 87 {
        75
    } else {
        100
    }
}

/// AP消費方式と現在APに応じた自動塗り予算APを計算する
pub fn compute_auto_paint_budget(
    cur_ap: i64,
    ap_mode: AutoPaintApMode,
    pct: i64,
    reserve_ap: i64,
) -> i64 {
    let ap = cur_ap.max(0);
    match ap_mode {
        AutoPaintApMode::Ratio => (ap * normalize_auto_paint_pct(pct)) / 100,
        AutoPaintApMode::Reserve => (ap - reserve_ap.max(0)).max(0),
    }
}

/// 自動塗りの対象範囲モード
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoPaintMode {
    #[default]
    All,
    Targeted,
}

impl AutoPaintMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Targeted => "targeted",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "targeted" => Self::Targeted,
            _ => Self::All,
        }
    }
}

/// 自動塗りの行動方針
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoPaintStrategy {
    #[default]
    Default,
    Invade,
    Defend,
}

impl AutoPaintStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Invade => "invade",
            Self::Defend => "defend",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "invade" => Self::Invade,
            "defend" => Self::Defend,
            _ => Self::Default,
        }
    }
}

/// 自動塗りの矩形範囲（両端含む閉区間・任意でパレット色指定）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AutoPaintRect {
    pub x1: u16,
    pub y1: u16,
    pub x2: u16,
    pub y2: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_id: Option<u8>,
}

/// 自動塗りの個別マス指定
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AutoPaintCell {
    pub x: u16,
    pub y: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_id: Option<u8>,
}

// Serde の構造体は配列も受理するため、入力をオブジェクトに限定する。
impl<'de> Deserialize<'de> for AutoPaintCell {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(remote = "AutoPaintCell")]
        struct Fields {
            x: u16,
            y: u16,
            color_id: Option<u8>,
        }

        struct CellVisitor;
        impl<'de> serde::de::Visitor<'de> for CellVisitor {
            type Value = AutoPaintCell;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("自動塗りのマス指定オブジェクト")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                Fields::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            }
        }
        deserializer.deserialize_map(CellVisitor)
    }
}

/// 自動塗りの範囲・マス指定ターゲット
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoPaintTargets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alliance_support: Option<bool>,
    #[serde(default)]
    pub rects: Vec<AutoPaintRect>,
    #[serde(default)]
    pub cells: Vec<AutoPaintCell>,
}

impl AutoPaintTargets {
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty() && self.cells.is_empty()
    }

    pub fn has_any_custom_color(&self) -> bool {
        self.rects.iter().any(|r| r.color_id.is_some())
            || self.cells.iter().any(|c| c.color_id.is_some())
    }

    pub fn parse_from_db(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_default()
    }

    /// 座標・色IDを正規化・重複除去（同一座標は後指定で上書き）しつつ、件数上限と盤面境界を検証する
    pub fn normalize_and_validate(
        &mut self,
        board_width: usize,
        board_height: usize,
    ) -> Result<(), String> {
        if self.rects.len() > MAX_AUTO_PAINT_RECTS {
            return Err(format!(
                "自動塗りの矩形範囲は最大 {} 件まで指定できます",
                MAX_AUTO_PAINT_RECTS
            ));
        }
        if self.cells.len() > MAX_AUTO_PAINT_CELLS {
            return Err(format!(
                "自動塗りの個別マスは最大 {} 件まで指定できます",
                MAX_AUTO_PAINT_CELLS
            ));
        }

        let mut validated_rects: Vec<AutoPaintRect> = Vec::with_capacity(self.rects.len());
        for rect in &self.rects {
            let (x1, x2) = if rect.x1 <= rect.x2 {
                (rect.x1, rect.x2)
            } else {
                (rect.x2, rect.x1)
            };
            let (y1, y2) = if rect.y1 <= rect.y2 {
                (rect.y1, rect.y2)
            } else {
                (rect.y2, rect.y1)
            };
            if (x2 as usize) >= board_width || (y2 as usize) >= board_height {
                return Err(format!(
                    "自動塗りの矩形範囲座標が盤面サイズ ({}×{}) の範囲外です",
                    board_width, board_height
                ));
            }
            validated_rects.push(AutoPaintRect {
                x1,
                y1,
                x2,
                y2,
                color_id: rect.color_id,
            });
        }
        // 同一座標の重複は後指定（最前面）を残し、重なる別矩形との優先順位を保つため末尾出現位置へ集約する
        let mut seen_rect_coords: HashSet<(u16, u16, u16, u16)> =
            HashSet::with_capacity(validated_rects.len());
        let mut normalized_rects: Vec<AutoPaintRect> = Vec::with_capacity(validated_rects.len());
        for norm in validated_rects.into_iter().rev() {
            if seen_rect_coords.insert((norm.x1, norm.y1, norm.x2, norm.y2)) {
                normalized_rects.push(norm);
            }
        }
        normalized_rects.reverse();
        let mut total_rect_cells: usize = 0;
        for norm in &normalized_rects {
            let w = (norm.x2 - norm.x1) as usize + 1;
            let h = (norm.y2 - norm.y1) as usize + 1;
            total_rect_cells = total_rect_cells.saturating_add(w.saturating_mul(h));
            if total_rect_cells > MAX_AUTO_PAINT_TOTAL_CELLS {
                return Err(format!(
                    "自動塗りの矩形範囲の合計面積は最大 {} マスまで指定できます",
                    MAX_AUTO_PAINT_TOTAL_CELLS
                ));
            }
        }
        self.rects = normalized_rects;

        let mut cell_index_by_coord: HashMap<(u16, u16), usize> =
            HashMap::with_capacity(self.cells.len());
        let mut normalized_cells: Vec<AutoPaintCell> = Vec::with_capacity(self.cells.len());
        for c in &self.cells {
            if (c.x as usize) >= board_width || (c.y as usize) >= board_height {
                return Err(format!(
                    "自動塗りの指定マス ({}, {}) が盤面サイズ ({}×{}) の範囲外です",
                    c.x, c.y, board_width, board_height
                ));
            }
            let norm = AutoPaintCell {
                x: c.x,
                y: c.y,
                color_id: c.color_id,
            };
            if let Some(&pos) = cell_index_by_coord.get(&(c.x, c.y)) {
                normalized_cells[pos] = norm;
            } else {
                cell_index_by_coord.insert((c.x, c.y), normalized_cells.len());
                normalized_cells.push(norm);
            }
        }
        self.cells = normalized_cells;

        Ok(())
    }
}

/// 個人設定の目標層数（0=ルール上限まで、1=重ね塗りなし、2..=指定層数まで）から実効重ね塗り上限を算出する
#[inline]
pub fn effective_auto_paint_reinforce_limit(target_layers: u8, rules_max_layers: u8) -> u8 {
    if target_layers == 0 {
        rules_max_layers
    } else {
        target_layers.min(rules_max_layers)
    }
}

//! デバッグ Bot の性格プロファイル・設定・決定論 PRNG。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 勢力ごとの戦略プロファイル（メモリ上のみで保持し、DB スキーマを変更しない）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPersonality {
    /// 平時の領土拡張を優先し、開戦は控えめ
    Expansionist,
    /// AP を温存しつつ隣接勢力へ積極的に宣戦・集中攻撃する
    Aggressive,
    /// 自国中核の防衛と補強を優先し、多正面戦を避ける
    Defensive,
    /// 交戦中で消耗した隣国や好機を狙って宣戦・参戦する
    Opportunist,
}

impl BotPersonality {
    pub fn from_index(idx: usize) -> Self {
        match idx % 4 {
            0 => Self::Expansionist,
            1 => Self::Aggressive,
            2 => Self::Defensive,
            _ => Self::Opportunist,
        }
    }

    /// 宣戦布告の好戦度係数
    pub fn aggression_weight(self) -> f64 {
        match self {
            Self::Aggressive => 1.8,
            Self::Opportunist => 1.3,
            Self::Expansionist => 0.7,
            Self::Defensive => 0.4,
        }
    }

    /// 防衛危機時に防衛方針へ振り向けるメンバー比率
    pub fn defense_member_ratio(self) -> f64 {
        match self {
            Self::Defensive => 0.65,
            Self::Expansionist => 0.45,
            Self::Opportunist => 0.40,
            Self::Aggressive => 0.25,
        }
    }

    /// 侵攻準備で目標とする AP 備蓄量（平均補充 tick 数換算）
    pub fn invasion_prep_ticks(self) -> i64 {
        match self {
            Self::Aggressive => 4,
            Self::Opportunist => 3,
            Self::Expansionist => 3,
            Self::Defensive => 4,
        }
    }

    /// 平時に侵攻準備フェーズへ入る基礎確率
    pub fn invasion_prep_start_prob(self) -> f64 {
        match self {
            Self::Aggressive => 0.28,
            Self::Opportunist => 0.22,
            Self::Expansionist => 0.12,
            Self::Defensive => 0.06,
        }
    }
}

/// 勢力ごとの戦略的 AP 運用ステート（メモリ上のみで保持し、DB スキーマを変更しない）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactionApPlan {
    /// 特定隣接勢力への侵攻に向けて AP を備蓄中
    PreparingInvasion {
        target_fid: i64,
        target_ap: i64,
        started_step: u64,
        deadline_step: u64,
    },
    /// 停戦・不可侵の終了間近に向けて AP を備蓄中
    TrucePrep {
        opponent_fid: i64,
        target_ap: i64,
        remaining_ticks: i64,
    },
    /// 防衛または好機待機のため平時でも一定 AP を温存中
    DefenseReserve { target_ap: i64 },
    /// 備蓄後の開戦直後（自動塗りの温存を0 APにして一気に放出する期間）
    OffensiveBurst { until_step: u64 },
}

impl FactionApPlan {
    pub fn reserve_ap(&self) -> i64 {
        match self {
            Self::PreparingInvasion { target_ap, .. }
            | Self::TrucePrep { target_ap, .. }
            | Self::DefenseReserve { target_ap } => *target_ap,
            Self::OffensiveBurst { .. } => 0,
        }
    }

    pub fn is_offensive_burst(&self, step: u64) -> bool {
        matches!(self, Self::OffensiveBurst { until_step } if step <= *until_step)
    }
}

/// デバッグ Bot の動作モード
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugBotMode {
    /// Bot 無効
    #[default]
    Off,
    /// 自動塗りのみ（Bot 介入なし）
    AutoOnly,
    /// 戦略層（自動塗り切替）＋戦術層（局所スコアリング塗り）
    Tactical,
    /// 戦略層＋戦術層＋動的ランダム外交（途中宣戦・参戦・停戦・新規同盟）
    Full,
}

impl DebugBotMode {
    pub fn strategy_enabled(self) -> bool {
        matches!(self, Self::Tactical | Self::Full)
    }

    #[allow(dead_code)]
    pub fn tactics_enabled(self) -> bool {
        matches!(self, Self::Tactical | Self::Full)
    }

    pub fn diplomacy_enabled(self) -> bool {
        matches!(self, Self::Full)
    }
}

/// `POST /api/admin/debug/bot/config` で受け取る設定
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DebugBotConfig {
    pub mode: DebugBotMode,
    pub seed: u64,
    pub war_declare_prob: f64,
    pub ally_join_prob: f64,
    pub ceasefire_prob: f64,
    pub alliance_prob: f64,
    pub alliance_join_prob: f64,
    pub alliance_leave_prob: f64,
    pub alliance_manage_prob: f64,
    pub protectorate_prob: f64,
    pub protectorate_release_prob: f64,
    pub max_alliances: Option<usize>,
    pub step_budget_ms: u64,
    pub max_tactical_actions_per_step: usize,
    pub diplomacy_interval_steps: u64,
}

impl Default for DebugBotConfig {
    fn default() -> Self {
        Self {
            mode: DebugBotMode::Off,
            seed: 1,
            war_declare_prob: 0.04,
            ally_join_prob: 0.08,
            ceasefire_prob: 0.03,
            alliance_prob: 0.03,
            alliance_join_prob: 0.04,
            alliance_leave_prob: 0.03,
            alliance_manage_prob: 0.03,
            protectorate_prob: 0.03,
            protectorate_release_prob: 0.02,
            max_alliances: None,
            step_budget_ms: 30,
            max_tactical_actions_per_step: 30,
            diplomacy_interval_steps: 5,
        }
    }
}

impl DebugBotConfig {
    pub fn sanitized(mut self) -> Self {
        self.war_declare_prob = self.war_declare_prob.clamp(0.0, 1.0);
        self.ally_join_prob = self.ally_join_prob.clamp(0.0, 1.0);
        self.ceasefire_prob = self.ceasefire_prob.clamp(0.0, 1.0);
        self.alliance_prob = self.alliance_prob.clamp(0.0, 1.0);
        self.alliance_join_prob = self.alliance_join_prob.clamp(0.0, 1.0);
        self.alliance_leave_prob = self.alliance_leave_prob.clamp(0.0, 1.0);
        self.alliance_manage_prob = self.alliance_manage_prob.clamp(0.0, 1.0);
        self.protectorate_prob = self.protectorate_prob.clamp(0.0, 1.0);
        self.protectorate_release_prob = self.protectorate_release_prob.clamp(0.0, 1.0);
        self.step_budget_ms = self.step_budget_ms.clamp(1, 5000);
        self.max_tactical_actions_per_step = self.max_tactical_actions_per_step.min(500);
        // 0 は「外交無効」の正式な設定値としてそのまま保持する
        self
    }
}

/// 依存ゼロの軽量決定論 PRNG (SplitMix64)
#[derive(Clone, Debug)]
pub struct BotRng {
    state: u64,
}

impl BotRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }

    pub fn gen_range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper
    }

    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.gen_range(i + 1);
            slice.swap(i, j);
        }
    }
}

/// AP 計画の有効範囲（シーズンID・永続盤面世代・Bot設定世代）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApPlanScope {
    pub season_id: i64,
    pub entity_generation: String,
    pub config_generation: u64,
}

/// `AppState` がメモリ上に保持するデバッグ Bot ランタイム状態
#[derive(Clone, Debug)]
pub struct DebugBotRuntime {
    pub config: DebugBotConfig,
    pub rng: BotRng,
    pub personalities: HashMap<i64, BotPersonality>,
    pub ap_plans: HashMap<i64, FactionApPlan>,
    pub ap_plan_scope: Option<ApPlanScope>,
    pub config_generation: u64,
    pub step_count: u64,
}

impl Default for DebugBotRuntime {
    fn default() -> Self {
        let config = DebugBotConfig::default();
        let rng = BotRng::new(config.seed);
        Self {
            config,
            rng,
            personalities: HashMap::new(),
            ap_plans: HashMap::new(),
            ap_plan_scope: None,
            config_generation: 0,
            step_count: 0,
        }
    }
}

impl DebugBotRuntime {
    pub fn configure(&mut self, config: DebugBotConfig) {
        let clean = config.sanitized();
        self.rng = BotRng::new(clean.seed);
        self.config = clean;
        self.personalities.clear();
        self.ap_plans.clear();
        self.ap_plan_scope = None;
        self.config_generation = self.config_generation.saturating_add(1);
        self.step_count = 0;
    }

    #[allow(dead_code)]
    pub fn personality_for(&mut self, faction_id: i64) -> BotPersonality {
        if let Some(&p) = self.personalities.get(&faction_id) {
            return p;
        }
        let idx = self.rng.gen_range(4);
        let p = BotPersonality::from_index(idx);
        self.personalities.insert(faction_id, p);
        p
    }
}

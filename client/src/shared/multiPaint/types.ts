import { EncirclementScanCache, EncirclementTicksEntry } from '../encirclement';
import {
  ActionMode,
  CostConfig,
  DEFAULT_DEV_AP_BASE_COST,
  DEFAULT_DEV_AP_COST_INCREMENT,
  DEFAULT_DEV_AP_COST_STEP,
  DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  SeasonPhase,
} from '../protocol';

/** 複数選択のデフォルト上限マス数（AP上限未取得時のフォールバック） */
export const MAX_MULTI_SELECT_CELLS = 100;

// 非連結マスでは橋頭堡を選ぶたびに残りの候補を再評価するため、計画規模を制限する。
const MULTI_SELECT_HARD_LIMIT = 512;

/** 現在のシーズン/ユーザー情報から複数選択の上限マス数をAP上限と計画規模の制限から算出する（未取得時は既定値へフォールバック） */
export function resolveMultiSelectMaxCells(
  season?: { effective_max_ap?: number | null; ap_config?: { max_ap?: number | null } | null } | null,
  user?: { max_ap?: number | null } | null
): number {
  const candidates = [season?.effective_max_ap, season?.ap_config?.max_ap, user?.max_ap];
  for (const raw of candidates) {
    if (typeof raw === 'number' && Number.isFinite(raw) && raw >= 1) {
      return Math.min(MULTI_SELECT_HARD_LIMIT, Math.trunc(raw));
    }
  }
  return MAX_MULTI_SELECT_CELLS;
}

/** logic.worker.ts と一致するデフォルトコスト設定 */
export const DEFAULT_COST_CONFIG: CostConfig = {
  claim_cost: 1,
  reinforce_cost: 1,
  enemy_normal_multiplier: 1.0,
  enemy_core_multiplier: 1.5,
  core_distance_threshold: 15,
  core_distance_step: 10,
  core_distance_rate: 1,
  encirclement_attack_discount_pct: DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  dev_ap_base_cost: DEFAULT_DEV_AP_BASE_COST,
  dev_ap_cost_step: DEFAULT_DEV_AP_COST_STEP,
  dev_ap_cost_increment: DEFAULT_DEV_AP_COST_INCREMENT,
};

export interface MultiSelectCell {
  x: number;
  y: number;
  /** 指定色（null/undefined の場合は勢力色デフォルト） */
  colorId?: number | null;
}

export type MultiSelectTool = 'cell' | 'rect' | 'rect-remove' | 'cluster' | 'pan';
export type MultiSelectStepKind = 'claim' | 'reinforce' | 'capture' | 'capture_core' | 'recolor' | 'develop';

export interface MultiSelectPlannedItem {
  supportOwner?: number;
  x: number;
  y: number;
  key: number;
  kind: MultiSelectStepKind;
  colorId: number | null;
  costAp: number;
  /** 初回アクション（claim/capture または初回 reinforce）の消費AP */
  firstStepCostAp?: number;
  baseCostAp?: number;
  /** このマスに対して計画された合計塗り回数（+1モード時は1） */
  actionCount?: number;
  /** 計画時点の自勢力層数（空き地/敵地は0） */
  startLayers?: number;
  /** このマスの目標到達層数 */
  targetLayers?: number;
  isEnclave: boolean;
  coreDistance: number;
  coreDistanceAddedAp: number;
  encirclementBonusPct?: number;
  costBeforeDiscount?: number;
  expectedNewCoreCoords?: Array<{ x: number; y: number }>;
  targetFactionId: number;
  needsWarConfirm: boolean;
  /** 保護解除を伴う防衛同盟の自動参戦が実際に反映されてから実行する */
  requiresAutoJoin?: boolean;
  order: number;
}

export interface MultiSelectSatisfiedItem {
  x: number;
  y: number;
  key: number;
  layers: number;
}

export interface MultiSelectSkippedItem {
  x: number;
  y: number;
  key: number;
  reason: string;
}

export interface MultiSelectWarTargetSummary {
  factionId: number;
  cellCount: number;
  totalCostAp: number;
}

export interface MultiSelectPlanParams {
  myFactionId: number;
  isLoggedIn?: boolean;
  mode: ActionMode;
  selectedColorId: number;
  support?: import('../diplomacy').AllianceSupport;
  seaSupplySupport?: import('../diplomacy').SeaSupplySupport;
  /** 各同盟の加盟勢力ID一覧（開戦時の防衛同盟自動参戦による仮想海上補給反映用） */
  allianceGroups?: ReadonlyArray<ReadonlyArray<number>>;
  warFactionIds: ReadonlySet<number>;
  allWarPairs?: ReadonlyArray<readonly [number, number]>;
  encirclementCaptureTicks?: number;
  truceFactionTicks?: ReadonlyMap<number, number>;
  protectedFactionTicks?: ReadonlyMap<number, number>;
  canDeclareWar: boolean;
  canRecolor: boolean;
  phase: SeasonPhase;
  costConfig?: CostConfig;
  maxLayers?: number;
  /** マス開発度の上限（mode === 2 時） */
  maxDevelopment?: number;
  /** ライブ開発度バッファ（mode === 2 時） */
  devCells?: Uint8Array<ArrayBufferLike>;
  /** 目標層数または目標開発度（null/undefined/<=0 の場合は従来の +1 モード） */
  targetLayers?: number | null;
  initialCoreRemaining?: number;
  /** 支援で旧中核を奪還した同盟国自身の連結昇格枠 */
  allyInitialCoreRemaining?: Readonly<Record<number, number>>;
  oldCoreTtlTicks?: number;
  getFactionCounts?: (fid: number) => { territory: number; cores: number };
  availableAp: number;
  /** 直前バッチから繰り越された包囲割引の丸め端数残高（x100単位） */
  initialDiscountDebtX100?: number;
  /** 繰り越し端数残高の最新値をサーバーから取得済みか（false の場合は概算表示） */
  discountDebtKnown?: boolean;
  encirclementCache?: EncirclementScanCache;
  encirclementTicksMap?: ReadonlyMap<number, EncirclementTicksEntry>;
}

export const ENEMY_REQUIRES_ADJACENCY_REASON =
  '他勢力のマスは自勢力マスに隣接するか、同じ海域の沿岸同士でないと奪取できません';
export const NON_WAR_NO_PERM_REASON = '非戦争勢力（開戦権限がありません）';

export interface MultiSelectWithoutWarPlan {
  executable: MultiSelectPlannedItem[];
  totalCostAp: number;
  totalActionCount?: number;
  insufficientAp: boolean;
  blockedCount: number;
  enclaveCount: number;
  coreDistancePenaltyCount: number;
  counts: {
    claim: number;
    reinforce: number;
    capture: number;
    recolor: number;
    develop?: number;
  };
}

export interface MultiSelectPlan {
  executable: MultiSelectPlannedItem[];
  alreadySatisfied?: MultiSelectSatisfiedItem[];
  skipped: MultiSelectSkippedItem[];
  totalCostAp: number;
  totalActionCount?: number;
  targetLayers?: number | null;
  insufficientAp: boolean;
  counts: {
    claim: number;
    reinforce: number;
    capture: number;
    recolor: number;
    develop?: number;
  };
  warTargets: MultiSelectWarTargetSummary[];
  enclaveCount: number;
  coreDistancePenaltyCount: number;
  encirclementBonusCount?: number;
  attackBonusSavedAp?: number;
  /** 包囲割引の繰り越し残高が未取得のため見積もりが概算であるか */
  discountEstimateApprox?: boolean;
  reorderedForAdjacency: boolean;
  withoutWar?: MultiSelectWithoutWarPlan;
}

export interface MultiSelectExecutionStep {
  item: MultiSelectPlannedItem;
  x: number;
  y: number;
  key: number;
  kind: MultiSelectStepKind;
  colorId: number | null;
  stepCostAp: number;
  stepBaseCostAp: number;
  isFirstStepForCell: boolean;
  isFinalStepForCell: boolean;
  stepTargetLayer: number;
  finalTargetLayer: number | null;
}

/** 複数選択の目標層数を正規化する（null/undefined/<=0 は従来の +1 モード） */
export function normalizeMultiSelectTargetLayers(
  targetLayers: number | null | undefined,
  maxLayers: number
): number | null {
  if (targetLayers === null || targetLayers === undefined || !Number.isFinite(targetLayers)) {
    return null;
  }
  const intVal = Math.trunc(targetLayers);
  if (intVal <= 0) return null;
  const effMax = Math.max(1, Math.trunc(maxLayers));
  return Math.min(effMax, Math.max(1, intVal));
}

/** 盤面座標を一意な整数キーへ変換する */
export function cellKey(x: number, y: number, boardWidth: number): number {
  return y * boardWidth + x;
}

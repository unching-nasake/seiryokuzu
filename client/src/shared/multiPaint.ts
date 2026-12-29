export {
  cellKey,
  DEFAULT_COST_CONFIG,
  ENEMY_REQUIRES_ADJACENCY_REASON,
  MAX_MULTI_SELECT_CELLS,
  NON_WAR_NO_PERM_REASON,
  normalizeMultiSelectTargetLayers,
  resolveMultiSelectMaxCells,
} from './multiPaint/types';
export type {
  MultiSelectCell,
  MultiSelectExecutionStep,
  MultiSelectPlan,
  MultiSelectPlannedItem,
  MultiSelectPlanParams,
  MultiSelectSatisfiedItem,
  MultiSelectSkippedItem,
  MultiSelectStepKind,
  MultiSelectTool,
  MultiSelectWarTargetSummary,
  MultiSelectWithoutWarPlan,
} from './multiPaint/types';

export {
  clampRectToBoard,
  collectRectAddCells,
  collectRectRemoveCells,
  collectRectUpsertCells,
} from './multiPaint/rectSelection';
export type { ClampedRect } from './multiPaint/rectSelection';

export {
  computeBatchStepDelayMs,
  computeRateLimitBackoffMs,
  estimateBatchDurationSec,
  isApShortageErrorMessage,
  isUnsupportedBatchProtocolErrorMessage,
  isFatalBatchErrorMessage,
  isGlobalRecolorRateLimitMessage,
  isRateLimitErrorMessage,
  isStrictRecolorRateLimitMessage,
} from './multiPaint/rateLimit';
export type { BatchDelayOptions, RateLimitBackoffOptions } from './multiPaint/rateLimit';

export {
  computeActionCost,
  computeCoreDistanceAddedAp,
  computeEnemyCaptureCost,
  computeOverseasCoastalCoreDistance,
  mergePendingCoreDist,
  scanNearestCoreChebyshevDistWithCutoff,
} from './multiPaint/cost';

export {
  buildMultiSelectExecutionSteps,
  iterateMultiSelectExecutionSteps,
  classifyBatchOwnedNeighbor,
  evaluateLiveBatchStep,
  shouldRetryPendingReflectSkip,
} from './multiPaint/liveExecution';
export type { LiveBatchCellSnapshot, LiveBatchStepDecision } from './multiPaint/liveExecution';

export { planMultiSelectExecution } from './multiPaint/planner';

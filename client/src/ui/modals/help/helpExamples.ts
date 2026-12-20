import { computeEffectiveEncirclementDiscountPct } from '../../../shared/encirclement';
import { computeCoreDistanceAddedAp, DEFAULT_COST_CONFIG } from '../../../shared/multiPaint';
import { computeActionCost } from '../../../shared/multiPaint';

/** ヘルプ表示向けに Tick 間隔の表記（毎Tick頻度・1Tickあたりの単位）を整形する */
export function formatHelpTickInterval(tickMin: number): {
  everyLabel: string;
  perTickLabel: string;
} {
  const safeMin = Math.max(1, Math.trunc(tickMin));
  if (safeMin === 60) {
    return { everyLabel: '1時間ごと', perTickLabel: '1時間/Tick' };
  }
  return { everyLabel: `${safeMin}分ごと`, perTickLabel: `${safeMin}分/Tick` };
}

/** 中核距離ペナルティの例示向けに、空き地コストが基本コストより増加する最初の距離とコストを算出する */
export function computeCoreDistanceExample(
  claimCost: number,
  coreThreshold: number,
  coreStep: number,
  coreRate: number
): { dist: number; cost: number } {
  const safeRate = Math.max(0, Math.round(coreRate));
  const dist = coreThreshold + 1;
  if (safeRate <= 0) {
    return { dist: coreThreshold + Math.max(1, Math.trunc(coreStep)), cost: Math.max(1, Math.round(claimCost)) };
  }
  return {
    dist,
    cost: computeActionCost(claimCost, safeRate),
  };
}

// 図とテストで同じ配置を使い、包囲の説明と実際の判定のずれを防ぐ。
export const siege = {
  closed: ['EEE', 'EAE', 'EEE'],
  gap: ['.EE', 'EAE', 'EEE'],
  core: ['EEE', 'ECE', 'EEE'],
  supplied: ['.....', '..C..', '~~~~~', '.EAE.', '.EEE.'],
  isolated: ['.....', '.....', '~~~~~', '.EAE.', '.EEE.'],
};

export function distanceSamples(cfg = DEFAULT_COST_CONFIG) {
  const threshold = cfg.core_distance_threshold;
  if (cfg.core_distance_rate <= 0) return [];
  return [threshold, threshold + 1, threshold + 1 + cfg.core_distance_step].map(distance => ({
    distance,
    cost: computeActionCost(cfg.claim_cost, computeCoreDistanceAddedAp(distance, cfg).addedAp),
  }));
}

export function discountSamples(max: number, ticks: number) {
  if (!max || ticks === 1) return [];
  const steps = ticks === 0 ? [0] : [0, 1, Math.floor(ticks / 2), ticks - 1];
  return [...new Set(steps)].map(tick => ({
    tick,
    percent: computeEffectiveEncirclementDiscountPct(max, tick, ticks),
  }));
}

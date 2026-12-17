export const METADATA_REFRESH_THROTTLE_MS = 300;

export type MetadataRefreshDecision =
  | { kind: 'run_now'; forceMe: boolean }
  | { kind: 'reuse_pending' }
  | { kind: 'queue_pending'; scheduleDelayMs: number | null };

export type TrailingRefreshDecision =
  | { kind: 'ignore' }
  | { kind: 'idle' }
  | { kind: 'run_now' }
  | { kind: 'schedule'; delayMs: number };

/**
 * `refreshMetadata` 呼び出し時の即時実行 / 待機予約 / 遅延タイマー要否を判定する純粋関数。
 */
export function decideMetadataRefresh(params: {
  force: boolean;
  nowMs: number;
  lastRefreshAtMs: number;
  hasInFlight: boolean;
  hasPending: boolean;
  hasTimer: boolean;
}): MetadataRefreshDecision {
  const { force, nowMs, lastRefreshAtMs, hasInFlight, hasPending, hasTimer } = params;
  if (force) {
    return { kind: 'run_now', forceMe: true };
  }
  const elapsed = nowMs - lastRefreshAtMs;
  if (elapsed >= METADATA_REFRESH_THROTTLE_MS && !hasInFlight) {
    return { kind: 'run_now', forceMe: false };
  }
  if (hasPending) {
    return { kind: 'reuse_pending' };
  }
  const scheduleDelayMs =
    !hasInFlight && !hasTimer ? Math.max(0, METADATA_REFRESH_THROTTLE_MS - elapsed) : null;
  return { kind: 'queue_pending', scheduleDelayMs };
}

/**
 * 実行中のメタデータ更新完了時に trailing 再取得を即時実行するかタイマー予約するか判定する純粋関数。
 */
export function decideTrailingRefreshAfterComplete(params: {
  isLatestInFlight: boolean;
  hasPending: boolean;
  hasTimer: boolean;
  nowMs: number;
  lastRefreshAtMs: number;
}): TrailingRefreshDecision {
  const { isLatestInFlight, hasPending, hasTimer, nowMs, lastRefreshAtMs } = params;
  if (!isLatestInFlight) {
    return { kind: 'ignore' };
  }
  if (!hasPending || hasTimer) {
    return { kind: 'idle' };
  }
  const waitMs = Math.max(0, METADATA_REFRESH_THROTTLE_MS - (nowMs - lastRefreshAtMs));
  if (waitMs === 0) {
    return { kind: 'run_now' };
  }
  return { kind: 'schedule', delayMs: waitMs };
}

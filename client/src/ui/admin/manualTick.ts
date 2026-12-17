import { ApiError } from '../../shared/api';

export interface ManualTickResult {
  tick_number: number;
  promoted_cores: number;
  expired_old_cores: number;
  changed_cell_count: number;
  newly_extinct_factions: number[];
}

export function generateManualTickOpId(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return `mtick-${globalThis.crypto.randomUUID()}`;
  }
  return `mtick-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

/** サーバーが手動Tickを明確に拒否した（未実行確定）エラーかどうか */
export function isDefinitiveManualTickRejection(
  err: unknown,
  retryingUncertain = false
): boolean {
  if (!(err instanceof ApiError) || err.status < 400 || err.status >= 500) {
    return false;
  }
  if (err.status === 408 || err.status === 499) {
    return false;
  }
  // 結果不明の操作を再確認中に照合前のレート制限(429)・認証(401)で弾かれた場合は、
  // 元操作の未実行が確定していないため操作IDを保持する
  if (retryingUncertain && (err.status === 429 || err.status === 401)) {
    return false;
  }
  return true;
}

/** 実行前の確認文言を最終回仕様（AP補充・自動塗り省略）に合わせて組み立てる */
export function buildManualTickConfirmMessage(
  tickNumber?: number,
  maxTicks?: number,
  retryingUncertain = false
): string {
  const retryPrefix = retryingUncertain
    ? '前回の手動Tick実行は結果不明のまま終了しました。同じ操作IDで再確認・再試行します。\n'
    : '';
  if (
    typeof tickNumber === 'number' &&
    typeof maxTicks === 'number' &&
    maxTicks > 0 &&
    tickNumber + 1 >= maxTicks
  ) {
    return `${retryPrefix}最終Tickを実行しますか？（上限到達により凍結フェーズへ移行します。最終回のためAP補充・自動塗りは行われません）`;
  }
  return `${retryPrefix}Tickを今すぐ1回実行しますか？（通常は全プレイヤーのAP補充・自動塗り・中核昇格が進行します。最終Tickに到達した場合はAP補充・自動塗りは省略され凍結フェーズへ移行します）`;
}

export type ManualTickOutcome =
  | { kind: 'ok'; result: ManualTickResult; refreshError?: unknown }
  | { kind: 'error'; error: unknown; uncertain: boolean };

export interface ManualTickBoardGuard {
  // デバッグ画面の一覧応答には管理者IDがない。
  adminId?: string;
  expectedSeasonId: number;
  entityGeneration: string;
}

export interface PendingManualTickOp extends ManualTickBoardGuard {
  opId: string;
}

export function matchesManualTickBoardGuard(
  pending: PendingManualTickOp | null,
  guard: ManualTickBoardGuard | null
): boolean {
  return (
    pending !== null &&
    guard !== null &&
    pending.adminId === guard.adminId &&
    pending.expectedSeasonId === guard.expectedSeasonId &&
    pending.entityGeneration === guard.entityGeneration
  );
}

/**
 * 手動Tickの確定処理と確定後の画面再取得を分離し、
 * タイムアウトや通信断など結果不明時は確認時の盤面に結び付けた操作IDを保持して
 * 同一盤面での再試行時のみ重複確定を防ぐ。
 */
export async function runManualTickOperation(params: {
  pendingOpRef: { current: PendingManualTickOp | null };
  boardGuard: ManualTickBoardGuard;
  triggerTick: (opId: string, boardGuard: ManualTickBoardGuard) => Promise<ManualTickResult>;
  refreshAfterTick: () => Promise<void>;
  isCurrent?: () => boolean;
  createOpId?: () => string;
}): Promise<ManualTickOutcome> {
  const existing = params.pendingOpRef.current;
  const wasRetryingUncertain = matchesManualTickBoardGuard(existing, params.boardGuard);
  const opId = wasRetryingUncertain
    ? existing!.opId
    : (params.createOpId ?? generateManualTickOpId)();
  params.pendingOpRef.current = {
    opId,
    ...params.boardGuard,
  };

  let result: ManualTickResult;
  try {
    result = await params.triggerTick(opId, params.boardGuard);
  } catch (error) {
    const definitive = isDefinitiveManualTickRejection(error, wasRetryingUncertain);
    if (definitive) {
      params.pendingOpRef.current = null;
    }
    return { kind: 'error', error, uncertain: !definitive };
  }

  // 確定応答を受け取った時点で操作IDを解放し、次回の意図した連続実行では新IDを使う
  params.pendingOpRef.current = null;
  if (params.isCurrent && !params.isCurrent()) {
    return { kind: 'ok', result };
  }

  try {
    await params.refreshAfterTick();
    return { kind: 'ok', result };
  } catch (refreshError) {
    return { kind: 'ok', result, refreshError };
  }
}

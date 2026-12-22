import { isUncertainAdminOperation } from './adminSession';

export interface ManualTickResult {
  tick_number: number;
  replayed?: boolean;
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
  return !isUncertainAdminOperation(err, retryingUncertain);
}

/** 指定Tickの次が上限（最終Tick）かどうかを判定する */
export function isFinalManualTick(tickNumber?: number, maxTicks?: number): boolean {
  return (
    typeof tickNumber === 'number' &&
    typeof maxTicks === 'number' &&
    maxTicks > 0 &&
    tickNumber + 1 >= maxTicks
  );
}

export interface ManualTickActionDisplay {
  kind: 'normal' | 'final' | 'retry' | 'retry-final' | 'lookup';
  label: string;
  note: string | null;
  title: string;
}

/**
 * デバッグパネル（確認ダイアログなし即時実行）向けに、
 * 通常実行・最終Tick・結果不明の再試行・開催外の結果照会を識別する表示を組み立てる。
 */
export function describeDebugManualTickAction(params: {
  tickNumber?: number;
  maxTicks?: number;
  retryingUncertain: boolean;
  lookupOnly: boolean;
  phaseActive: boolean;
}): ManualTickActionDisplay {
  if (params.lookupOnly) {
    return {
      kind: 'lookup',
      label: 'Tick結果照会',
      note: '開催外のため前回の確定結果のみ照会します（新規Tickは実行しません）。',
      title: '前回の手動Tickの確定結果のみを同じ操作IDで照会します',
    };
  }
  const isFinal = isFinalManualTick(params.tickNumber, params.maxTicks);
  if (params.retryingUncertain) {
    return {
      kind: isFinal ? 'retry-final' : 'retry',
      label: isFinal ? '最終Tick再確認/再試行' : 'Tick再確認/再試行',
      note: isFinal
        ? '前回は結果不明です。同じ操作IDで再確認・再試行します（未実行なら最終Tick：凍結移行・AP補充/自動塗り省略）。'
        : '前回は結果不明です。同じ操作IDで再確認・再試行します（未実行なら実行されます）。',
      title: '結果不明の前回操作を同じ操作IDで再確認・再試行します（未実行の場合は実行されます）',
    };
  }
  if (isFinal) {
    return {
      kind: 'final',
      label: '最終Tick実行',
      note: '次は最終Tickです（凍結移行・AP補充/自動塗り省略）。',
      title: '最終Tickを実行します（上限到達で凍結移行・AP補充/自動塗り省略）',
    };
  }
  return {
    kind: 'normal',
    label: 'Tick実行',
    note: null,
    title: params.phaseActive
      ? '確認なしでTickを1回即時実行します'
      : '開催フェーズ中のみ実行できます',
  };
}

/** 実行前の確認文言を最終回仕様（AP補充・自動塗り省略）に合わせて組み立てる */
export function buildManualTickConfirmMessage(
  tickNumber?: number,
  maxTicks?: number,
  retryingUncertain = false,
  lookupOnly = false
): string {
  if (lookupOnly) return '前回の手動Tickの確定結果を照合しますか？ 新しいTickは実行しません。';
  const retryPrefix = retryingUncertain
    ? '前回の手動Tick実行は結果不明のまま終了しました。同じ操作IDで再確認・再試行します。\n'
    : '';
  if (isFinalManualTick(tickNumber, maxTicks)) {
    return `${retryPrefix}最終Tickを実行しますか？（上限到達により凍結フェーズへ移行します。最終回のためAP補充・自動塗りは行われません）`;
  }
  return `${retryPrefix}Tickを今すぐ1回実行しますか？（通常は全プレイヤーのAP補充・自動塗り・中核昇格が進行します。最終Tickに到達した場合はAP補充・自動塗りは省略され凍結フェーズへ移行します）`;
}

export type ManualTickOutcome =
  | { kind: 'ok'; result: ManualTickResult; refreshError?: unknown }
  | { kind: 'error'; error: unknown; uncertain: boolean };

export interface ManualTickBoardGuard {
  // 旧サーバーのデバッグ一覧には管理者IDがない。
  adminId?: string;
  expectedSeasonId: number;
  entityGeneration: string;
  expectedTickNumber?: number;
  expectedMaxTicks?: number;
}

export interface PendingManualTickOp extends ManualTickBoardGuard {
  opId: string;
}

export function manualTickPayload(guard: ManualTickBoardGuard, lookupOnly: boolean) {
  return {
    expected_season_id: guard.expectedSeasonId,
    entity_generation: guard.entityGeneration,
    expected_tick_number: guard.expectedTickNumber,
    expected_max_ticks: guard.expectedMaxTicks,
    lookup_only: lookupOnly,
  };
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
  // 照合時は最新の画面で確認内容を上書きしない。別のTickへ進むには新たな確認が必要。
  const pending = wasRetryingUncertain
    ? { ...existing! }
    : { opId: (params.createOpId ?? generateManualTickOpId)(), ...params.boardGuard };
  params.pendingOpRef.current = pending;
  const { opId, ...guard } = pending;
  const isCurrent = () => params.pendingOpRef.current === pending && params.isCurrent?.() !== false;

  let result: ManualTickResult;
  try {
    result = await params.triggerTick(opId, guard);
  } catch (error) {
    const definitive = isDefinitiveManualTickRejection(error, wasRetryingUncertain);
    if (definitive && isCurrent()) {
      params.pendingOpRef.current = null;
    }
    return { kind: 'error', error, uncertain: !definitive };
  }

  // 移動元で受け取った確定応答は、移動先での再照合に委ねる。
  if (!isCurrent()) {
    return { kind: 'ok', result };
  }

  try {
    await params.refreshAfterTick();
    return { kind: 'ok', result };
  } catch (refreshError) {
    return { kind: 'ok', result, refreshError };
  } finally {
    // 再取得中に画面を離れたり再認証が必要になったりすると、確定結果はまだ表示されない。
    if (isCurrent()) params.pendingOpRef.current = null;
  }
}

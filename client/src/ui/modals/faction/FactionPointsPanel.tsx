import { pendingOperations, reserveOperation, forgetOperation, PendingStorageError } from './pendingPoints';
import { useLayoutEffect, useEffect, useMemo, useRef, useState } from 'preact/hooks';
import { ApiError, api, type ConfirmedActor } from '../../../shared/api';
import { formatPointsShort, formatPointsSigned } from '../../../shared/pointFormat';
import {
  DEFAULT_POINT_AP_DISTRIBUTION_COST,
  DEFAULT_POINT_AP_DISTRIBUTION_TICKS,
  DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS,
  DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS,
  DEFAULT_POINT_UNIT,
  DiplomacyState,
  FactionDetail,
  FactionSummary,
  PALETTE_HEX,
} from '../../../shared/protocol';

const formatPayment = (amount: number) => amount.toLocaleString('ja-JP');

export interface PendingDistributionOp {
  scopeKey: string;
  opId: string;
  expectedCost: number;
  expectedRefillMin?: number;
  expectedRefillMax?: number;
  expectedDistributionTicks: number;
  expectedMemberCount: number;
  expectedCooldownTicks?: number;
}

export interface PendingSendOp {
  scopeKey: string;
  opId: string;
  targetFactionId: number;
  targetFactionName: string;
  inFlight?: boolean;
  amount: number;
}

export interface PendingRequestOp {
  scopeKey: string;
  opId: string;
  targetFactionId: number;
  targetFactionName: string;
  inFlight?: boolean;
  amount: number;
}

const transferListeners = new Set<() => void>();
const notifyTransfers = () => transferListeners.forEach(listener => listener());

const MAX_PENDING_SEND_OPS_PER_SCOPE = 10;
const sending = new Set<string>();
function storedTransfers(kind: 'send' | 'request', scope: string) {
  return pendingOperations<PendingSendOp>(kind, scope)
    .map(op => ({ ...op, inFlight: sending.has(op.opId) }));
}

function removeStoredPendingSendOp(scopeKey: string, opId: string): void {
  sending.delete(opId);
  forgetOperation('send', scopeKey, opId);
  notifyTransfers();
}

function removeStoredPendingRequestOp(scopeKey: string, opId: string): void {
  sending.delete(opId);
  forgetOperation('request', scopeKey, opId);
  notifyTransfers();
}

/** テスト用: モジュール保持中の未確定直接送金・支払要求IDを初期化する */
export function clearStoredPendingSendOpsForTests(): void {
  sending.clear();

}

export interface FactionPointsPanelProps {
  actor: ConfirmedActor;
  detail: FactionDetail;
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  myFactionId: number;
  seasonId?: number;
  canManage: boolean;
  pointUnit?: string;
  pointApDistributionCost?: number;
  pointApDistributionTicks?: number;
  apRefillMin?: number;
  apRefillMax?: number;
  pointApGrantCooldownTicks?: number;
  pointSettlementIntervalTicks?: number;
  nextPointSettlementInTicks?: number;
  pendingDistributionOpRef?: { current: PendingDistributionOp | null };
  isPhaseLocked: boolean;
  busy: boolean;
  busyRef: { current: boolean };
  mountedRef: { current: boolean };
  setBusy: (busy: boolean) => void;
  onReloadDetail: (fid: number, silent?: boolean) => Promise<void>;
  onRefresh: () => Promise<void>;
  isPointsOwnerCurrent?: () => boolean;
  onRefreshHistory?: () => Promise<void>;
  onToast: (msg: string, kind?: 'info' | 'success' | 'error' | 'war') => void;
}

/** 勢力ポイントの残高・決算内訳・AP均等配布・送金/要求を扱うパネル */
export function FactionPointsPanel({
  actor,
  detail,
  factions,
  diplomacy,
  myFactionId,
  seasonId,
  canManage: authorized,
  pointUnit = DEFAULT_POINT_UNIT,
  pointApDistributionCost,
  pointApDistributionTicks,
  apRefillMin,
  apRefillMax,
  pointApGrantCooldownTicks,
  pointSettlementIntervalTicks,
  nextPointSettlementInTicks,
  pendingDistributionOpRef: externalPendingDistributionOpRef,
  isPhaseLocked,
  busy,
  busyRef,
  mountedRef,
  setBusy,
  onReloadDetail,
  onRefresh, onRefreshHistory, isPointsOwnerCurrent = () => true,
  onToast: showToast,
}: FactionPointsPanelProps) {
  const [confirmDistOpen, setConfirmDistOpen] = useState(false);
  const [targetFactionId, setTargetFactionId] = useState<string>('');
  const [transferAmountInput, setTransferAmountInput] = useState('');
  const fallbackPendingDistOpRef = useRef<PendingDistributionOp | null>(null);
  const pendingDistOpRef = externalPendingDistributionOpRef ?? fallbackPendingDistOpRef;
  const ready = /^\d+$/.test(diplomacy.points_generation ?? '');
  const canManage = authorized && ready;
  const distScopeKey = ready
    ? `${actor.id}:${myFactionId}:${seasonId ?? 0}:board:${diplomacy.points_generation}`
    : '';
  const sendScopeKey = distScopeKey;
  const autoEnabled = detail.auto_ap_charge ?? false;
  const autoReserve = detail.auto_ap_reserve ?? 0;
  const [autoDraft, setAutoDraft] = useState<{ enabled: boolean; reserve: string; version: string; stale?: boolean } | null>(null);
  useLayoutEffect(() => {
    setAutoDraft(null);
  }, [distScopeKey, canManage]);
  const reserve = autoDraft && /^\d+$/.test(autoDraft.reserve) ? Number(autoDraft.reserve) : NaN;
  const validReserve = Number.isSafeInteger(reserve);
  const autoConflict = autoDraft && (autoDraft.stale || autoDraft.version !== detail.auto_ap_version);
  const canSaveAuto = canManage && !autoConflict && detail.auto_ap_version !== undefined && !busy && !isPhaseLocked && validReserve &&
    (autoDraft?.enabled !== autoEnabled || reserve !== autoReserve);
  const [, bumpPendingTick] = useState(0);
  useLayoutEffect(() => {
    const update = () => bumpPendingTick(n => n + 1);
    transferListeners.add(update);
    globalThis.addEventListener?.('storage', update);
    return () => {
      transferListeners.delete(update);
      globalThis.removeEventListener?.('storage', update);
    };
  }, []);
  const savedDist = pendingOperations<PendingDistributionOp>('ap', distScopeKey)[0];
  const activePendingDist = savedDist ?? (
    pendingDistOpRef.current && pendingDistOpRef.current.scopeKey === distScopeKey
      ? pendingDistOpRef.current
      : null);
  const activePendingSends = storedTransfers('send', sendScopeKey);
  const activePendingRequests = storedTransfers('request', sendScopeKey);

  const nextOpId = () =>
    typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(36).slice(2)}`;

  // 成功応答の破損・通信断・認証切れ・タイムアウト・レート制限・5xx は未処理確定とみなさず照合用に操作IDを保持する
  const isUnknownMutationError = (err: unknown) =>
    !(err instanceof ApiError) ||
    err.status < 400 ||
    err.status === 408 ||
    err.status === 499 ||
    err.status === 401 ||
    err.status === 429 ||
    err.status >= 500;

  const isCancelledTransfer = (err: unknown) =>
    err instanceof ApiError && err.status === 404 && err.code === 'point_op_not_found' &&
    (err.data as { cancelled?: unknown } | undefined)?.cancelled === true;

  const points = detail.points ?? 0;
  const isDeficit = Boolean(detail.ap_refill_halved) || points < 0;
  const settlementIncome = detail.settlement_income ?? 0;
  const settlementUpkeep = detail.settlement_upkeep ?? 0;
  const settlementTributeDelta = detail.settlement_tribute_delta ?? 0;
  const settlementNet = detail.settlement_net ?? 0;
  const settlementInterval =
    pointSettlementIntervalTicks ??
    detail.point_settlement_interval_ticks ??
    DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS;
  const nextSettlementIn = Math.max(
    1,
    nextPointSettlementInTicks ??
      detail.next_point_settlement_in_ticks ??
      settlementInterval
  );
  const distCost =
    pointApDistributionCost ??
    detail.point_ap_distribution_cost ??
    DEFAULT_POINT_AP_DISTRIBUTION_COST;
  const distTicks =
    pointApDistributionTicks ??
    detail.point_ap_distribution_ticks ??
    DEFAULT_POINT_AP_DISTRIBUTION_TICKS;
  const hasValidEstimate =
    apRefillMin !== undefined &&
    apRefillMax !== undefined &&
    Number.isFinite(apRefillMin) &&
    Number.isFinite(apRefillMax) &&
    apRefillMin >= 0 &&
    apRefillMax >= apRefillMin;
  const minTotalAp = hasValidEstimate ? Math.floor(apRefillMin) * distTicks : undefined;
  const maxTotalAp = hasValidEstimate ? Math.floor(apRefillMax) * distTicks : undefined;
  const rangeLabel =
    minTotalAp !== undefined && maxTotalAp !== undefined
      ? `${minTotalAp.toLocaleString()}〜${maxTotalAp.toLocaleString()} AP`
      : `見積もり未取得（通常補充 ${distTicks} Tick 分）`;
  const cooldownConfig =
    pointApGrantCooldownTicks ??
    detail.point_ap_grant_cooldown_ticks ??
    DEFAULT_POINT_AP_GRANT_COOLDOWN_TICKS;
  const cooldown = detail.ap_grant_cooldown_ticks ?? 0;
  const memberCount = detail.members.length;

  useLayoutEffect(() => {
    setConfirmDistOpen(false);
  }, [myFactionId, distCost, distTicks, apRefillMin, apRefillMax, memberCount, cooldownConfig, distScopeKey]);

  const otherFactions = useMemo(
    () => factions.filter((f) => f.id !== myFactionId),
    [factions, myFactionId]
  );

  const selectedTargetId = useMemo(() => {
    if (!targetFactionId) return 0;
    const parsed = Number(targetFactionId);
    if (Number.isInteger(parsed) && parsed > 0 && otherFactions.some((f) => f.id === parsed)) {
      return parsed;
    }
    return 0;
  }, [otherFactions, targetFactionId]);

  useEffect(() => {
    if (targetFactionId && selectedTargetId === 0) {
      setTargetFactionId('');
    }
  }, [selectedTargetId, targetFactionId]);

  const canDistribute =
    canManage &&
    !isPhaseLocked &&
    !busy &&
    !activePendingDist &&
    hasValidEstimate &&
    cooldown <= 0 &&
    memberCount > 0 &&
    points >= distCost;
  const canCheckPendingDist = Boolean(canManage && !busy && activePendingDist);
  const canRetryPendingDist = Boolean(
    canManage && !isPhaseLocked && !busy && activePendingDist?.scopeKey === distScopeKey
  );

  const parsedTransferAmount = Number(transferAmountInput.trim());
  const transferAmountValid =
    Number.isSafeInteger(parsedTransferAmount) && parsedTransferAmount > 0;
  // 未確定の同一操作を新しいIDで再実行しない。保留枠が埋まった場合も古いIDを押し出さない。
  const canStartTransfer = (pending: readonly (PendingSendOp | PendingRequestOp)[]) =>
    pending.length < MAX_PENDING_SEND_OPS_PER_SCOPE &&
    !pending.some(op => op.targetFactionId === selectedTargetId && op.amount === parsedTransferAmount);
  const canSend =
    canManage &&
    !isPhaseLocked &&
    !busy &&
    selectedTargetId > 0 &&
    transferAmountValid &&
    points >= parsedTransferAmount && canStartTransfer(activePendingSends);
  const canRequest =
    canManage && !isPhaseLocked && !busy && selectedTargetId > 0 && transferAmountValid &&
    canStartTransfer(activePendingRequests);

  const proposals = diplomacy.point_proposals ?? [];
  const incomingProposals = proposals.filter((p) => p.from_faction_id === myFactionId);
  const outgoingProposals = proposals.filter((p) => p.to_faction_id === myFactionId);

  const onToast: typeof showToast = (...args) => {
    if (isPointsOwnerCurrent()) showToast(...args);
  };
  const runAction = async <T,>(
    fn: () => Promise<T>,
    successMsg: string | ((result: T) => string),
    opts?: {
      autoSettings?: boolean;
      proposalResponse?: boolean;
      allowWhenPhaseLocked?: boolean;
      onSuccess?: () => void;
      onKnownError?: (err: unknown) => void;
      onUnknownError?: () => void;
    }
  ) => {
    if (busyRef.current || (!opts?.allowWhenPhaseLocked && isPhaseLocked) || !canManage) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const result = await fn();
      opts?.onSuccess?.();
      if (!isPointsOwnerCurrent()) return;
      onToast(typeof successMsg === 'function' ? successMsg(result) : successMsg, 'success');
      if (mountedRef.current) {
        await onReloadDetail(myFactionId, true).catch(() => {});
      }
      if (!opts?.autoSettings && isPointsOwnerCurrent()) await onRefresh().catch(() => {});
    } catch (err) {
      if (opts?.autoSettings && isUnknownMutationError(err)) {
        onToast('自動APチャージ設定の保存結果を確認できませんでした。最新の設定を確認してください。', 'error');
        if (isPointsOwnerCurrent() && mountedRef.current) await onReloadDetail(myFactionId, true).catch(() => {});
        return;
      }
      if (err instanceof PendingStorageError) {
        notifyTransfers();
        onToast(err.message, 'error');
        return;
      }
      if (opts?.proposalResponse && (isUnknownMutationError(err) || (err instanceof ApiError && err.status === 404))) {
        onToast('支払要求の処理結果は未確認です。履歴・要対応一覧・残高を確認してください。', 'error');
        if (!isPointsOwnerCurrent()) return;
        await Promise.allSettled([
          onRefresh(), onRefreshHistory?.(),
          mountedRef.current ? onReloadDetail(myFactionId, true) : undefined,
        ]);
        return;
      }
      if (isUnknownMutationError(err)) {
        opts?.onUnknownError?.();
        onToast(
          `${(err as Error).message}（結果未確定のため操作IDを保持しました。再実行すると二重消費せずに照合できます）`,
          'error'
        );
      } else {
        opts?.onKnownError?.(err);
        onToast((err as Error).message, 'error');
      }
      if (isPointsOwnerCurrent() && err instanceof ApiError && [401, 404, 409].includes(err.status)) {
        if (mountedRef.current) {
          await onReloadDetail(myFactionId, true).catch(() => {});
        }
        if (!opts?.autoSettings && isPointsOwnerCurrent()) await onRefresh().catch(() => {});
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) setBusy(false);
    }
  };

  const clearPendingDistOp = (op: PendingDistributionOp) => {
    forgetOperation('ap', op.scopeKey, op.opId);
    if (pendingDistOpRef.current?.opId === op.opId) pendingDistOpRef.current = null;
    notifyTransfers();
    if (mountedRef.current) bumpPendingTick((n) => n + 1);
  };

  const formatDistResultToast = (
    res: {
      distributed: boolean;
      spent_points: number;
      drawn_total_ap: number;
      member_count: number;
      per_member_ap: number;
      actual_total_ap: number;
    },
    prefix?: string
  ) => {
    if (!res.distributed) {
      return `${prefix ? `${prefix}: ` : ''}実配布APが0のため消費・待機は発生しませんでした（抽選総AP: ${res.drawn_total_ap.toLocaleString()} / 対象: ${res.member_count}人）`;
    }
    return `${prefix ? `${prefix}（` : ''}実付与合計: ${res.actual_total_ap.toLocaleString()} AP / 抽選総AP: ${res.drawn_total_ap.toLocaleString()} / 対象: ${res.member_count}人 / 1人あたり割当（上限適用前）: ${res.per_member_ap.toLocaleString()} AP / 消費: ${formatPayment(res.spent_points)}${pointUnit}${prefix ? '）' : ''}`;
  };

  const handleConfirmDistribute = () => {
    if (!canDistribute) return;
    const op: PendingDistributionOp = {
      scopeKey: distScopeKey,
      opId: nextOpId(),
      expectedCost: distCost,
      expectedRefillMin: apRefillMin,
      expectedRefillMax: apRefillMax,
      expectedDistributionTicks: distTicks,
      expectedMemberCount: memberCount,
      expectedCooldownTicks: cooldownConfig,
    };
    void runAction(
      async () => {
        await reserveOperation('ap', op, pending => !pending.length);
        pendingDistOpRef.current = op;
        notifyTransfers();
        return api.distributeFactionAp(myFactionId, actor, {
          idempotencyKey: op.opId,
          expectedCost: op.expectedCost,
          expectedRefillMin: op.expectedRefillMin,
          expectedRefillMax: op.expectedRefillMax,
          expectedDistributionTicks: op.expectedDistributionTicks,
          expectedMemberCount: op.expectedMemberCount,
          expectedCooldownTicks: op.expectedCooldownTicks,
        });
      },
      (res) => formatDistResultToast(res, res.distributed ? 'APチャージを完了しました' : undefined),
      {
        onSuccess: () => {
          clearPendingDistOp(op);
          if (mountedRef.current) setConfirmDistOpen(false);
        },
        onUnknownError: () => {
          if (mountedRef.current) {
            setConfirmDistOpen(false);
            bumpPendingTick((n) => n + 1);
          }
        },
        onKnownError: (err) => {
          clearPendingDistOp(op);
          if (mountedRef.current && err instanceof ApiError && err.status === 409) {
            setConfirmDistOpen(false);
          }
        },
      }
    );
  };

  const handleCheckPendingDist = () => {
    const op = activePendingDist;
    if (!op || !canCheckPendingDist) return;
    void runAction(
      () =>
        api.distributeFactionAp(myFactionId, actor, {
          idempotencyKey: op.opId,
          expectedCost: op.expectedCost,
          expectedRefillMin: op.expectedRefillMin,
          expectedRefillMax: op.expectedRefillMax,
          expectedDistributionTicks: op.expectedDistributionTicks,
          expectedMemberCount: op.expectedMemberCount,
          expectedCooldownTicks: op.expectedCooldownTicks,
          checkOnly: true,
        }),
      (res) => formatDistResultToast(res, '前回のAPチャージは確定済みでした'),
      {
        allowWhenPhaseLocked: true,
        onSuccess: () => {
          clearPendingDistOp(op);
        },
        onUnknownError: () => {
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: (err) => {
          if (!isCancelledTransfer(err)) return;
          clearPendingDistOp(op);
          if (err instanceof ApiError && err.status === 404) {
            onToast(
              '前回の操作は未処理でした。最新の条件を確認して改めて実行してください',
              'info'
            );
          }
        },
      }
    );
  };

  const handleRetryPendingDist = () => {
    const op = activePendingDist;
    if (!op || !canRetryPendingDist) return;
    void runAction(
      () =>
        api.distributeFactionAp(myFactionId, actor, {
          idempotencyKey: op.opId,
          expectedCost: op.expectedCost,
          expectedRefillMin: op.expectedRefillMin,
          expectedRefillMax: op.expectedRefillMax,
          expectedDistributionTicks: op.expectedDistributionTicks,
          expectedMemberCount: op.expectedMemberCount,
          expectedCooldownTicks: op.expectedCooldownTicks,
        }),
      (res) => formatDistResultToast(res, res.distributed ? 'APチャージを完了しました' : undefined),
      {
        onSuccess: () => {
          clearPendingDistOp(op);
          if (mountedRef.current) setConfirmDistOpen(false);
        },
        onUnknownError: () => {
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: (err) => {
          // 再試行の拒否だけでは初回の成否は不明。サーバーが取消を確定した場合だけ解除する。
          if (err instanceof ApiError && err.status === 409 && err.code === 'point_op_cancelled' &&
              (err.data as { cancelled?: unknown } | undefined)?.cancelled === true) {
            clearPendingDistOp(op);
            if (mountedRef.current) setConfirmDistOpen(false);
          }
        },
      }
    );
  };

  const handleSend = () => {
    if (!canSend || !canStartTransfer(storedTransfers('send', sendScopeKey))) return;
    const targetId = selectedTargetId;
    const amount = parsedTransferAmount;
    const targetName =
      otherFactions.find((f) => f.id === targetId)?.name ?? `勢力 #${targetId}`;
    const op: PendingSendOp = {
      scopeKey: sendScopeKey,
      opId: nextOpId(),
      targetFactionId: targetId,
      targetFactionName: targetName,
      amount,
    };
    void runAction(
      async () => {
        await reserveOperation('send', op, canStartTransfer);
        sending.add(op.opId);
        notifyTransfers();
        return api.sendFactionPoints(targetId, amount, actor, { idempotencyKey: op.opId });
      },
      `「${targetName}」へ ${formatPayment(amount)}${pointUnit} を送金しました`,
      {
        onSuccess: () => {
          removeStoredPendingSendOp(op.scopeKey, op.opId);
          if (mountedRef.current) {
            setTransferAmountInput('');
            bumpPendingTick((n) => n + 1);
          }
        },
        onUnknownError: () => {
          sending.delete(op.opId);
          notifyTransfers();
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: () => {
          removeStoredPendingSendOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
      }
    );
  };

  const handleCheckPendingSend = (op: PendingSendOp) => {
    if (op.inFlight || !canManage || busy) return;
    const targetName =
      otherFactions.find((f) => f.id === op.targetFactionId)?.name ?? op.targetFactionName;
    void runAction(
      () =>
        api.sendFactionPoints(op.targetFactionId, op.amount, actor, {
          idempotencyKey: op.opId,
          checkOnly: true,
        }),
      `前回の送金は確定済みでした（「${targetName}」へ ${formatPayment(op.amount)}${pointUnit}）`,
      {
        allowWhenPhaseLocked: true,
        onSuccess: () => {
          removeStoredPendingSendOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onUnknownError: () => {
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: (err) => {
          if (!isCancelledTransfer(err)) return;
          removeStoredPendingSendOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
          if (err instanceof ApiError && err.status === 404) {
            onToast(
              '前回の送金は未処理でした。必要に応じて改めて送金してください',
              'info'
            );
          }
        },
      }
    );
  };

  const handleRequest = () => {
    if (!canRequest || !canStartTransfer(storedTransfers('request', sendScopeKey))) return;
    const targetId = selectedTargetId;
    const amount = parsedTransferAmount;
    const targetName =
      otherFactions.find((f) => f.id === targetId)?.name ?? `勢力 #${targetId}`;
    const op: PendingRequestOp = {
      scopeKey: sendScopeKey,
      opId: nextOpId(),
      targetFactionId: targetId,
      targetFactionName: targetName,
      amount,
    };
    void runAction(
      async () => {
        await reserveOperation('request', op, canStartTransfer);
        sending.add(op.opId);
        notifyTransfers();
        return api.requestFactionPoints(targetId, amount, actor, { idempotencyKey: op.opId });
      },
      `「${targetName}」へ ${formatPayment(amount)}${pointUnit} の支払いを要求しました`,
      {
        onSuccess: () => {
          removeStoredPendingRequestOp(op.scopeKey, op.opId);
          if (mountedRef.current) {
            setTransferAmountInput('');
            bumpPendingTick((n) => n + 1);
          }
        },
        onUnknownError: () => {
          sending.delete(op.opId);
          notifyTransfers();
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: () => {
          removeStoredPendingRequestOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
      }
    );
  };

  const handleCheckPendingRequest = (op: PendingRequestOp) => {
    if (op.inFlight || !canManage || busy) return;
    const targetName =
      otherFactions.find((f) => f.id === op.targetFactionId)?.name ?? op.targetFactionName;
    void runAction(
      () =>
        api.requestFactionPoints(op.targetFactionId, op.amount, actor, {
          idempotencyKey: op.opId,
          checkOnly: true,
        }),
      `前回の支払要求は確定済みでした（「${targetName}」へ ${formatPayment(op.amount)}${pointUnit}）`,
      {
        allowWhenPhaseLocked: true,
        onSuccess: () => {
          removeStoredPendingRequestOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onUnknownError: () => {
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
        },
        onKnownError: (err) => {
          if (!isCancelledTransfer(err)) return;
          removeStoredPendingRequestOp(op.scopeKey, op.opId);
          if (mountedRef.current) bumpPendingTick((n) => n + 1);
          if (err instanceof ApiError && err.status === 404) {
            onToast(
              '前回の支払要求は未処理でした。必要に応じて改めて要求してください',
              'info'
            );
          }
        },
      }
    );
  };

  return (
    <div style={{ marginTop: '10px', fontSize: '12.5px' }}>
      {isDeficit && (
        <div
          role="alert"
          style={{
            padding: '8px 12px',
            borderRadius: '8px',
            background: 'rgba(185, 28, 28, 0.25)',
            border: '1px solid rgba(248, 113, 113, 0.6)',
            color: '#fecaca',
            marginBottom: '10px',
            lineHeight: 1.5,
          }}
        >
          <strong>赤字状態（AP補充半減中）:</strong>{' '}
          残高がマイナスのため、全メンバーの毎Tick AP補充量が半分（端数切り捨て）になっています。残高を 0 以上に戻すと次の決算または送金で回復します。
        </div>
      )}

      <div
        style={{
          display: 'grid',
          gridTemplateColumns: 'repeat(auto-fit, minmax(min(100%, 118px), 1fr))',
          gap: '8px',
          padding: '10px 12px',
          borderRadius: '10px',
          background: 'rgba(15,23,42,0.65)',
          border: '1px solid var(--border-glass)',
          marginBottom: '10px',
        }}
      >
        <div>
          <div class="muted-note">保有ポイント</div>
          <div
            style={{ fontSize: '21px', fontWeight: 700, color: isDeficit ? '#fca5a5' : undefined }}
            title={`${points.toLocaleString()} ${pointUnit}`}
          >
            {formatPointsShort(points)}
            {pointUnit}
          </div>
        </div>
        <div>
          <div class="muted-note">純増減</div>
          <div
            style={{
              fontSize: '21px',
              fontWeight: 700,
              color: settlementNet < 0 ? '#fca5a5' : settlementNet > 0 ? '#86efac' : undefined,
            }}
            title={`${settlementNet > 0 ? '+' : ''}${settlementNet.toLocaleString()} ${pointUnit}`}
          >
            {formatPointsSigned(settlementNet)}
            {pointUnit}
          </div>
        </div>
        <div>
          <div class="muted-note">APチャージ待機</div>
          <div
            style={{
              fontSize: '15px',
              fontWeight: 600,
              color: cooldown > 0 ? '#fcd34d' : 'var(--text-main)',
            }}
          >
            {cooldown > 0 ? `残り ${cooldown} Tick` : '実行可能'}
          </div>
        </div>
        <div>
          <div class="muted-note">決算間隔 / 次回</div>
          <div style={{ fontSize: '15px', fontWeight: 600 }}>
            {settlementInterval}Tごと / 残{nextSettlementIn}T
          </div>
        </div>
      </div>

      <details class="settlement-details">
        <summary>決算の内訳</summary>
        <div class="settlement-grid">
          <div>
            <div class="muted-note">中核産出</div>
            <div
              style={{ fontSize: '14px', fontWeight: 600, color: '#86efac' }}
              title={`+${settlementIncome.toLocaleString()} ${pointUnit}`}
            >
              +{formatPointsShort(settlementIncome)}
              {pointUnit}
            </div>
          </div>
          <div>
            <div class="muted-note">占領地維持費</div>
            <div
              style={{ fontSize: '14px', fontWeight: 600, color: '#fca5a5' }}
              title={`-${settlementUpkeep.toLocaleString()} ${pointUnit}`}
            >
              -{formatPointsShort(settlementUpkeep)}
              {pointUnit}
            </div>
          </div>
          <div>
            <div class="muted-note">保護国移転</div>
            <div
              style={{ fontSize: '14px', fontWeight: 600 }}
              title={`${settlementTributeDelta > 0 ? '+' : ''}${settlementTributeDelta.toLocaleString()} ${pointUnit}`}
            >
              {formatPointsSigned(settlementTributeDelta)}
              {pointUnit}
            </div>
          </div>
        </div>
      </details>

      {authorized && !ready && <p class="muted-note">盤面を確認中です。確認後にポイント操作ができます。</p>}
      {!authorized && (
        <p class="muted-note" style={{ marginBottom: '10px' }}>
          ※ APチャージ・ポイント送金・要求・要求への応答は勢力主および副主のみ実行できます。
        </p>
      )}

      <div class="section-title">APチャージ</div>
      <div
        style={{
          padding: '10px 12px',
          borderRadius: '8px',
          background: 'rgba(15,23,42,0.45)',
          border: '1px solid var(--border-glass)',
          marginBottom: '12px',
        }}
      >
        <div class="muted-note" style={{ marginBottom: '6px' }}>
          消費ポイント:{' '}
          <strong title={`${distCost.toLocaleString()} ${pointUnit}`}>
            {formatPayment(distCost)}
            {pointUnit}
          </strong>
          （総AP抽選範囲: {rangeLabel} / 対象: {memberCount}人） ／ クールダウン: {cooldownConfig} Tick
        </div>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            disabled={!canDistribute}
            onClick={() => setConfirmDistOpen(true)}
          >
            APチャージ
          </button>
          {activePendingDist && (
            <>
              <button
                type="button"
                class="btn btn-sm"
                disabled={!canCheckPendingDist}
                onClick={handleCheckPendingDist}
              >
                前回の結果を確認
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={!canRetryPendingDist}
                onClick={handleRetryPendingDist}
              >
                同じ条件で再試行
              </button>
            </>
          )}
        </div>
        <div style={{ marginTop: '10px', display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
          <strong>自動発動 {autoEnabled ? 'オン' : 'オフ'}</strong>
          <span>温存額 {autoReserve.toLocaleString()}{pointUnit}</span>
          {canManage && !autoDraft && (
            <button type="button" class="btn btn-sm" disabled={busy || isPhaseLocked}
              onClick={() => setAutoDraft({
                enabled: autoEnabled, reserve: String(autoReserve), version: detail.auto_ap_version ?? '',
              })}>
              自動発動を設定
            </button>
          )}
        </div>
        {canManage && autoDraft && (
          <div style={{ display: 'grid', gap: '8px', marginTop: '8px' }}>
            <label>
              <input type="checkbox" checked={autoDraft.enabled} disabled={busy || isPhaseLocked}
                onChange={e => setAutoDraft({ ...autoDraft, enabled: e.currentTarget.checked })} />
              APチャージを自動発動する
            </label>
            <label>温存額{' '}
              <input type="text" inputMode="numeric" value={autoDraft.reserve} disabled={busy || isPhaseLocked}
                style={{ width: '11em', maxWidth: '60%' }} aria-invalid={!validReserve}
                onInput={e => setAutoDraft({ ...autoDraft, reserve: e.currentTarget.value })} /> {pointUnit}
            </label>
            <div class="muted-note">
              ログアウト中も、AP補充対象Tickの自動塗り前（決算・通常AP補充後）に判定し、自動塗りがオンならチャージ分をそのTickで即時利用します。開幕Tick 0・最終凍結Tickは対象外です。待機が終わり、費用を引いて温存額以上が残れば1回発動します。実配布が0ならポイントを消費しません。温存額は自動発動にのみ適用します。
            </div>
            {autoConflict && (
              <div role="alert">
                設定が変更されました。入力内容は保持しています。
                {detail.auto_ap_version && detail.auto_ap_version !== autoDraft.version ? (
                  <div>
                    最新設定は{autoEnabled ? 'オン' : 'オフ'}、温存額 {autoReserve.toLocaleString()}{pointUnit} です。
                    <button type="button" class="btn btn-sm" disabled={busy}
                      onClick={() => setAutoDraft({ ...autoDraft, version: detail.auto_ap_version!, stale: false })}>
                      最新設定を確認して編集を続ける
                    </button>
                  </div>
                ) : (
                  <button type="button" class="btn btn-sm" disabled={busy}
                    onClick={() => void onReloadDetail(myFactionId, true).catch(() => {})}>
                    最新設定を再取得
                  </button>
                )}
              </div>
            )}
            {validReserve
              ? <div>発動に必要な残高 {(BigInt(reserve) + BigInt(distCost)).toLocaleString()}{pointUnit}</div>
              : <div role="alert">温存額は0〜9,007,199,254,740,991の整数で入力してください。</div>}
            <div style={{ display: 'flex', gap: '8px' }}>
              <button type="button" class="btn btn-sm btn-primary" disabled={!canSaveAuto}
                onClick={() => {
                  if (!canSaveAuto || !isPointsOwnerCurrent()) return;
                  void runAction(() => api.setAutoApCharge(myFactionId, actor, {
                    enabled: autoDraft.enabled, reserve, generation: diplomacy.points_generation!,
                    expected_version: autoDraft.version,
                    expected_enabled: autoEnabled, expected_reserve: autoReserve,
                  }), '自動APチャージ設定を保存しました', {
                    autoSettings: true,
                    onSuccess: () => setAutoDraft(current => current === autoDraft ? null : current),
                    onKnownError: err => {
                      if (err instanceof ApiError && err.status === 409) {
                        setAutoDraft(current => current === autoDraft ? { ...current, stale: true } : current);
                      }
                    },
                  });
                }}>
                自動発動設定を保存
              </button>
              <button type="button" class="btn btn-sm" disabled={busy} onClick={() => setAutoDraft(null)}>キャンセル</button>
            </div>
          </div>
        )}
        {confirmDistOpen && canDistribute && (
          <div
            role="region"
            aria-label="APチャージの確認"
            style={{
              marginTop: '8px',
              padding: '8px 10px',
              borderRadius: '8px',
              background: 'rgba(30, 58, 138, 0.25)',
              border: '1px solid rgba(96, 165, 250, 0.45)',
              display: 'flex',
              flexDirection: 'column',
              gap: '6px',
            }}
          >
            <div>
              <strong>
                {formatPayment(distCost)}
                {pointUnit}
              </strong>{' '}
              を消費して、総AP抽選範囲 <strong>{rangeLabel}</strong>（{distTicks} Tick分）を対象メンバー{' '}
              <strong>{memberCount}人</strong> へAPチャージ（均等配布）しますか？ 購入後の待機は {cooldownConfig} Tick です。
            </div>
            <div class="muted-note">
              ※ 抽選総量を対象人数で切り捨て等分します。個人AP上限で切り捨てられた分や余りは再配分されないため、実際の付与量は抽選値より少なくなる場合があります。
            </div>
            <div style={{ display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                disabled={!canDistribute}
                onClick={handleConfirmDistribute}
              >
                実行する
              </button>
              <button
                type="button"
                class="btn btn-sm"
                disabled={busy}
                onClick={() => setConfirmDistOpen(false)}
              >
                キャンセル
              </button>
            </div>
          </div>
        )}
        {!hasValidEstimate && (
          <div class="muted-note" style={{ marginTop: '4px', color: '#fcd34d' }}>
            通常AP補充の見積もり範囲を取得できていないため実行できません。
          </div>
        )}
        {cooldown > 0 && (
          <div class="muted-note" style={{ marginTop: '4px', color: '#fcd34d' }}>
            クールダウン中のため、あと {cooldown} Tick 実行できません。
          </div>
        )}
        {cooldown <= 0 && points < distCost && (
          <div class="muted-note" style={{ marginTop: '4px', color: '#fca5a5' }}>
            ポイントが{' '}
            <span title={`${(distCost - points).toLocaleString()} ${pointUnit}`}>
              {formatPayment(distCost - points)}
              {pointUnit}
            </span>{' '}
            不足しています。
          </div>
        )}
      </div>

      <div class="section-title">他勢力への送金・要求</div>
      {activePendingSends.length > 0 && (
        <div
          role="region"
          aria-label="未確定の直接送金"
          style={{
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(245,158,11,0.12)',
            border: '1px solid rgba(245,158,11,0.35)',
            marginBottom: '10px',
            display: 'flex',
            flexDirection: 'column',
            gap: '6px',
          }}
        >
          <div class="muted-note" style={{ color: '#fde68a' }}>
            結果未確定の直接送金があります。
            {activePendingSends.length >= MAX_PENDING_SEND_OPS_PER_SCOPE
              ? '新しい送金の前に保留中の結果を確認してください。'
              : '同じ相手に同額を送る前に、前回の結果を確認してください。'}
          </div>
          {activePendingSends.map((op) => {
            const labelName =
              otherFactions.find((f) => f.id === op.targetFactionId)?.name ?? op.targetFactionName;
            return (
              <div
                key={op.opId}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  gap: '8px',
                  flexWrap: 'wrap',
                }}
              >
                <div>
                  「<strong>{labelName}</strong>」へ{' '}
                  <strong title={`${op.amount.toLocaleString()} ${pointUnit}`}>
                    {formatPayment(op.amount)}
                    {pointUnit}
                  </strong>
                </div>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={op.inFlight || !canManage || busy}
                  onClick={() => handleCheckPendingSend(op)}
                >
                  {op.inFlight ? '応答待ち' : '前回の送金結果を確認'}
                </button>
              </div>
            );
          })}
        </div>
      )}
      {activePendingRequests.length > 0 && (
        <div
          role="region"
          aria-label="未確定の支払要求"
          style={{
            padding: '8px 10px',
            borderRadius: '8px',
            background: 'rgba(59,130,246,0.12)',
            border: '1px solid rgba(96,165,250,0.35)',
            marginBottom: '10px',
            display: 'flex',
            flexDirection: 'column',
            gap: '6px',
          }}
        >
          <div class="muted-note" style={{ color: '#bfdbfe' }}>
            結果未確定の支払要求があります。
            {activePendingRequests.length >= MAX_PENDING_SEND_OPS_PER_SCOPE
              ? '新しい要求の前に保留中の結果を確認してください。'
              : '同じ相手に同額を要求する前に、前回の結果を確認してください。'}
          </div>
          {activePendingRequests.map((op) => {
            const labelName =
              otherFactions.find((f) => f.id === op.targetFactionId)?.name ?? op.targetFactionName;
            return (
              <div
                key={op.opId}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  gap: '8px',
                  flexWrap: 'wrap',
                }}
              >
                <div>
                  「<strong>{labelName}</strong>」へ{' '}
                  <strong title={`${op.amount.toLocaleString()} ${pointUnit}`}>
                    {formatPayment(op.amount)}
                    {pointUnit}
                  </strong>{' '}
                  の支払要求
                </div>
                <button
                  type="button"
                  class="btn btn-sm"
                  disabled={op.inFlight || !canManage || busy}
                  onClick={() => handleCheckPendingRequest(op)}
                >
                  {op.inFlight ? '応答待ち' : '前回の要求結果を確認'}
                </button>
              </div>
            );
          })}
        </div>
      )}
      {otherFactions.length === 0 ? (
        <p class="muted-note" style={{ marginBottom: '12px' }}>
          対象の他勢力がありません。
        </p>
      ) : (
        <div
          style={{
            padding: '10px 12px',
            borderRadius: '8px',
            background: 'rgba(15,23,42,0.45)',
            border: '1px solid var(--border-glass)',
            marginBottom: '12px',
          }}
        >
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
            <select
              class="input"
              aria-label="対象勢力"
              style={{ minWidth: '140px', padding: '4px 8px', fontSize: '12.5px' }}
              disabled={!canManage || isPhaseLocked || busy}
              value={selectedTargetId > 0 ? String(selectedTargetId) : ''}
              onChange={(e) => setTargetFactionId((e.target as HTMLSelectElement).value)}
            >
              <option value="">勢力を選択...</option>
              {otherFactions.map((f) => (
                <option key={f.id} value={f.id}>
                  {f.name}
                </option>
              ))}
            </select>
            <input
              type="number"
              class="input"
              aria-label="ポイント量"
              min={1}
              step={1}
              placeholder={`量 (${pointUnit})`}
              style={{ width: '120px', padding: '4px 8px', fontSize: '12.5px' }}
              disabled={!canManage || isPhaseLocked || busy}
              value={transferAmountInput}
              onInput={(e) => setTransferAmountInput((e.target as HTMLInputElement).value)}
            />
            <button
              type="button"
              class="btn btn-sm btn-primary"
              disabled={!canSend}
              onClick={handleSend}
            >
              送金する
            </button>
            <button
              type="button"
              class="btn btn-sm"
              disabled={!canRequest}
              onClick={handleRequest}
            >
              要求する
            </button>
          </div>
          {transferAmountValid && points < parsedTransferAmount && (
            <div class="muted-note" style={{ marginTop: '4px', color: '#fca5a5' }}>
              保有ポイントが不足しているため送金できません（要求は可能です）。
            </div>
          )}
        </div>
      )}

      <div class="section-title">受信中のポイント要求 ({incomingProposals.length})</div>
      {incomingProposals.length === 0 ? (
        <p class="muted-note" style={{ marginBottom: '10px' }}>
          届いているポイント要求はありません。
        </p>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', marginBottom: '10px' }}>
          {incomingProposals.map((p) => {
            const requester = factions.find((f) => f.id === p.to_faction_id);
            const shortage = points < p.amount;
            return (
              <div
                key={p.id}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  gap: '8px',
                  flexWrap: 'wrap',
                  padding: '8px 10px',
                  borderRadius: '8px',
                  background: 'rgba(245,158,11,0.12)',
                  border: '1px solid rgba(245,158,11,0.3)',
                }}
              >
                <div>
                  {requester && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[requester.color_id & 0xff] }}
                    />
                  )}
                  <strong>{p.to_faction_name}</strong> から{' '}
                  <strong title={`${p.amount.toLocaleString()} ${pointUnit}`}>
                    {formatPayment(p.amount)}
                    {pointUnit}
                  </strong>{' '}
                  の支払い要求
                  {shortage && (
                    <span class="muted-note" style={{ marginLeft: '6px', color: '#fca5a5' }}>
                      （残高不足）
                    </span>
                  )}
                </div>
                {canManage && (
                  <div style={{ display: 'flex', gap: '6px' }}>
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      disabled={busy || isPhaseLocked || shortage}
                      onClick={() =>
                        void runAction(
                          () => api.respondPointProposal(p.id, true, actor),
                          `「${p.to_faction_name}」へ ${formatPayment(p.amount)}${pointUnit} を支払いました`,
                          { proposalResponse: true }
                        )
                      }
                    >
                      承認（支払）
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm btn-danger"
                      disabled={busy || isPhaseLocked}
                      onClick={() =>
                        void runAction(
                          () => api.respondPointProposal(p.id, false, actor),
                          `「${p.to_faction_name}」からの要求を却下しました`,
                          { proposalResponse: true }
                        )
                      }
                    >
                      却下
                    </button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      <div class="section-title">送信中のポイント要求 ({outgoingProposals.length})</div>
      {outgoingProposals.length === 0 ? (
        <p class="muted-note">送信中のポイント要求はありません。</p>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          {outgoingProposals.map((p) => {
            const payer = factions.find((f) => f.id === p.from_faction_id);
            return (
              <div
                key={p.id}
                style={{
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  gap: '8px',
                  flexWrap: 'wrap',
                  padding: '8px 10px',
                  borderRadius: '8px',
                  background: 'rgba(15,23,42,0.55)',
                  border: '1px solid var(--border-glass)',
                }}
              >
                <div>
                  {payer && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[payer.color_id & 0xff] }}
                    />
                  )}
                  <strong>{p.from_faction_name}</strong> へ{' '}
                  <strong title={`${p.amount.toLocaleString()} ${pointUnit}`}>
                    {formatPayment(p.amount)}
                    {pointUnit}
                  </strong>{' '}
                  を要求中
                </div>
                {canManage && (
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={busy || isPhaseLocked}
                    onClick={() =>
                      void runAction(
                        () => api.cancelPointProposal(p.id, actor),
                        `「${p.from_faction_name}」へのポイント要求を取り下げました`,
                        { proposalResponse: true }
                      )
                    }
                  >
                    取り下げ
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

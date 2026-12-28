import { DiplomacyState, UserProfile, WireActionMode } from '../../../shared/protocol';
import { PendingWarAction } from '../../appHelpers';
import { SentBatchActionQueueItem } from '../../useMultiSelectController';
import { GlContextStatus, guardGlContextAction } from '../glContextGuard';
import { AddToastFn, RefBox } from '../useNotificationController';

/** 単発塗り送信に必要な最小限の依存 */
export interface SendSingleActionDeps {
  netWorkerRef: RefBox<Worker | null>;
  nextActionIdRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  sentActionQueueRef: RefBox<SentBatchActionQueueItem[]>;
  boardSyncConnSeqRef?: RefBox<number | null>;
  glContextLossSeqRef?: RefBox<number>;
  liveViewGenRef?: RefBox<number>;
  addToast?: AddToastFn;
}

const SINGLE_ACTION_WORKER_UNAVAILABLE_MESSAGE =
  '通信の準備が完了していません。しばらく待ってから再度お試しください';
const SINGLE_ACTION_POST_FAILED_MESSAGE =
  '操作の送信に失敗しました。しばらく待ってから再度お試しください';

/** 単発塗り送信の入力パラメータ */
export interface SendSingleActionInput {
  x: number;
  y: number;
  mode: WireActionMode;
  colorId: number;
  costAp: number;
  costKnown: boolean;
  confirmWar: boolean;
  warTargetFactionId?: number;
  warActorFactionId?: number;
  warMaxCostAp?: number;
  warScopeVersion?: bigint;
  warDiplomacy?: DiplomacyState;
  expectedOwner?: number;
  expectedFactionId?: number;
  disableAllianceSupport?: boolean;
  reinforceOnly?: boolean;
  expectedUserId?: number;
  expectedLogoutId?: string;
}

export type SendSingleActionResult =
  | { ok: true; actionId: number }
  | { ok: false; reason: 'worker_unavailable' | 'post_failed'; error?: unknown };

/**
 * 単発塗り操作の操作 ID 採番・FIFO 登録・Network Worker 送信を一括で行う。
 * Worker 未接続時や postMessage 失敗時は FIFO を汚さずに巻き戻す。
 */
export function sendSingleAction(
  deps: SendSingleActionDeps,
  input: SendSingleActionInput
): SendSingleActionResult {
  const worker = deps.netWorkerRef.current;
  if (!worker) {
    deps.addToast?.(SINGLE_ACTION_WORKER_UNAVAILABLE_MESSAGE, 'error');
    return { ok: false, reason: 'worker_unavailable' };
  }

  const actionId = ++deps.nextActionIdRef.current;
  const wsConnSeq = deps.boardSyncConnSeqRef?.current ?? undefined;
  const glLossSeq = deps.glContextLossSeqRef?.current;
  const liveViewGen = deps.liveViewGenRef?.current;

  const queueEntry: SentBatchActionQueueItem = {
    id: actionId,
    x: input.x,
    y: input.y,
    mode: input.mode,
    colorId: input.colorId,
    costAp: input.costAp,
    costKnown: input.costKnown,
    ...(input.warTargetFactionId !== undefined
      ? { warTargetFactionId: input.warTargetFactionId, warActorFactionId: input.warActorFactionId,
          warScopeVersion: input.warScopeVersion, warDiplomacy: input.warDiplomacy }
      : {}),
    ...(input.expectedOwner ? { expectedOwner: input.expectedOwner } : {}),
    glLossSeq,
    ...(liveViewGen !== undefined ? { liveViewGen } : {}),
    ...(wsConnSeq !== undefined ? { wsConnSeq } : {}),
  };

  deps.sentActionQueueRef.current.push(queueEntry);

  try {
    worker.postMessage({
      type: 'sendAction',
      ...(input.reinforceOnly ? { reinforceOnly: true } : {}),
      ...(input.disableAllianceSupport ? { disableAllianceSupport: true } : {}),
      ...(input.expectedOwner ? { expectedOwner: input.expectedOwner } : {}),
      actionId,
      x: input.x,
      y: input.y,
      mode: input.mode,
      colorId: input.colorId,
      confirmWar: input.confirmWar,
      ...(input.warTargetFactionId !== undefined
        ? { warTargetFactionId: input.warTargetFactionId }
        : {}),
      ...(input.warActorFactionId !== undefined
        ? { warActorFactionId: input.warActorFactionId }
        : {}),
      ...(input.warMaxCostAp !== undefined ? { warMaxCostAp: input.warMaxCostAp } : {}),
      ...(input.warScopeVersion !== undefined ? { warScopeVersion: input.warScopeVersion } : {}),
      ...(input.expectedFactionId !== undefined
        ? { expectedFactionId: input.expectedFactionId }
        : {}),
      ...(input.expectedUserId !== undefined ? { expectedUserId: input.expectedUserId } : {}),
      ...(input.expectedLogoutId !== undefined
        ? { expectedLogoutId: input.expectedLogoutId }
        : {}),
      wsGen: deps.wsGenRef.current,
      ...(wsConnSeq !== undefined ? { wsConnSeq } : {}),
    });
    return { ok: true, actionId };
  } catch (error) {
    const idx = deps.sentActionQueueRef.current.lastIndexOf(queueEntry);
    if (idx >= 0) {
      deps.sentActionQueueRef.current.splice(idx, 1);
    }
    deps.addToast?.(SINGLE_ACTION_POST_FAILED_MESSAGE, 'error');
    return { ok: false, reason: 'post_failed', error };
  }
}

export interface ConfirmPendingWarActionDeps extends SendSingleActionDeps {
  glContextStatusRef?: RefBox<GlContextStatus>;
  timelapseModeRef?: RefBox<boolean>;
  boardSyncedRef?: RefBox<boolean>;
  stateRef: RefBox<{ user: UserProfile | null; diplomacy?: DiplomacyState; singleSupport?: boolean }>;
  addToast: AddToastFn;
  setPendingWar: (value: PendingWarAction | null) => void;
}

/**
 * 開戦確認モーダル確定時のガード検証と単発塗り送信を行う。
 * 描画喪失・タイムラプス中・旧表示世代時は確認モーダルを破棄し、盤面未同期・AP不足・送信失敗時はモーダルを維持して手動再試行できるようにする。
 */
export function confirmPendingWarAction(
  deps: ConfirmPendingWarActionDeps,
  pendingWar: PendingWarAction,
  user: UserProfile | null
):
  | SendSingleActionResult
  | { ok: false; reason: 'gl_lost' | 'stale_live_view' | 'board_unsynced' | 'insufficient_ap' | 'missing_scope' } {
  if (guardGlContextAction(deps.glContextStatusRef?.current, deps.addToast)) {
    deps.setPendingWar(null);
    return { ok: false, reason: 'gl_lost' };
  }
  if (
    deps.timelapseModeRef?.current ||
    (deps.liveViewGenRef &&
      pendingWar.liveViewGen !== undefined &&
      pendingWar.liveViewGen !== deps.liveViewGenRef.current)
  ) {
    deps.setPendingWar(null);
    return { ok: false, reason: 'stale_live_view' };
  }
  if (deps.boardSyncedRef && !deps.boardSyncedRef.current) {
    deps.addToast('盤面を同期中です。同期完了後に再度お試しください', 'info');
    return { ok: false, reason: 'board_unsynced' };
  }
  const latestUser = deps.stateRef.current.user ?? user;
  const curAp = deps.stateRef.current.user?.ap ?? 0;
  if (pendingWar.costAp > curAp) {
    deps.addToast(
      `APが不足しています（必要: ${pendingWar.costAp} AP / 保有: ${curAp} AP）`,
      'error'
    );
    return { ok: false, reason: 'insufficient_ap' };
  }

  if (pendingWar.warScopeVersion === undefined) {
    deps.addToast('開戦対象を確認できません。外交情報を再取得してからお試しください', 'info');
    return { ok: false, reason: 'missing_scope' };
  }
  const result = sendSingleAction(deps, {
    disableAllianceSupport: deps.stateRef.current.singleSupport === false,
    x: pendingWar.x,
    y: pendingWar.y,
    mode: pendingWar.mode,
    colorId: pendingWar.colorId,
    costAp: pendingWar.costAp,
    costKnown: true,
    confirmWar: true,
    expectedOwner: pendingWar.expectedOwner,
    warTargetFactionId: pendingWar.targetFactionId,
    warActorFactionId: pendingWar.actorFactionId ?? latestUser?.faction_id ?? 0,
    warMaxCostAp: pendingWar.costAp,
    warScopeVersion: pendingWar.warScopeVersion,
    warDiplomacy: deps.stateRef.current.diplomacy,
    expectedUserId: latestUser?.id,
    expectedLogoutId: latestUser?.logout_id,
  });
  if (result.ok) {
    deps.setPendingWar(null);
  }
  return result;
}

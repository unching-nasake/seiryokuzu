import { BatchActionOutcome } from '../appHelpers';
import { SentBatchActionQueueItem } from '../useMultiSelectController';

export type DequeueActionResultOutput =
  | { ignored: true }
  | {
      ignored: false;
      sent: SentBatchActionQueueItem | undefined;
      nextQueue: SentBatchActionQueueItem[];
      timedOut: boolean;
      batchActionId: number | undefined;
    };

export type RemoveFailedActionOutput =
  | { ignored: true }
  | {
      ignored: false;
      failedBatchId: number | undefined;
      nextQueue: SentBatchActionQueueItem[];
    };

/**
 * サーバーからの `actionResult` 受信時に WS 世代と物理接続番号を検証し、送信済みアクションキューから先頭要素を取り出す。
 */
export function dequeueActionResult(
  queue: readonly SentBatchActionQueueItem[],
  msgWsGen: number | undefined,
  currentWsGen: number,
  msgWsConnSeq?: number,
  currentWsConnSeq?: number | null
): DequeueActionResultOutput {
  if (msgWsGen !== undefined && msgWsGen !== currentWsGen) {
    return { ignored: true };
  }
  if (msgWsConnSeq !== undefined) {
    if (
      currentWsConnSeq !== undefined &&
      currentWsConnSeq !== null &&
      msgWsConnSeq !== currentWsConnSeq
    ) {
      return { ignored: true };
    }
    if (queue.length === 0) {
      return { ignored: true };
    }
    if (queue[0].wsConnSeq !== undefined && queue[0].wsConnSeq !== msgWsConnSeq) {
      return { ignored: true };
    }
  }
  const [sent, ...rest] = queue;
  const timedOut = Boolean(sent?.timedOut);
  return {
    ignored: false,
    sent,
    nextQueue: rest,
    timedOut,
    batchActionId: timedOut ? undefined : sent?.batchActionId,
  };
}

/**
 * `actionSendFailed` 受信時に WS 世代・物理接続番号を検証し、対象アクション（または末尾要素）をキューから除去して一括操作 ID を返す。
 */
export function removeFailedActionFromQueue(
  queue: readonly SentBatchActionQueueItem[],
  msgWsGen: number | undefined,
  currentWsGen: number,
  actionId: number | undefined,
  msgWsConnSeq?: number,
  currentWsConnSeq?: number | null
): RemoveFailedActionOutput {
  if (msgWsGen !== undefined && msgWsGen !== currentWsGen) {
    return { ignored: true };
  }
  if (actionId !== undefined) {
    const failedItem = queue.find((item) => item.id === actionId);
    return {
      ignored: false,
      failedBatchId: failedItem?.batchActionId,
      nextQueue: queue.filter((item) => item.id !== actionId),
    };
  }
  if (msgWsConnSeq !== undefined) {
    if (
      currentWsConnSeq !== undefined &&
      currentWsConnSeq !== null &&
      msgWsConnSeq !== currentWsConnSeq
    ) {
      return { ignored: true };
    }
    if (
      queue.length > 0 &&
      queue[queue.length - 1].wsConnSeq !== undefined &&
      queue[queue.length - 1].wsConnSeq !== msgWsConnSeq
    ) {
      return { ignored: true };
    }
  }
  if (queue.length === 0) {
    return {
      ignored: false,
      failedBatchId: undefined,
      nextQueue: [],
    };
  }
  const popped = queue[queue.length - 1];
  return {
    ignored: false,
    failedBatchId: popped.batchActionId,
    nextQueue: queue.slice(0, -1),
  };
}

/**
 * 指定した一括操作 ID に対応する waiter を取得して Map から削除する。
 */
export function takeBatchActionWaiter(
  waiters: Map<number, (result: BatchActionOutcome) => void>,
  batchActionId: number | undefined
): ((result: BatchActionOutcome) => void) | undefined {
  if (batchActionId === undefined) {
    return undefined;
  }
  const waiter = waiters.get(batchActionId);
  if (waiter) {
    waiters.delete(batchActionId);
  }
  return waiter;
}

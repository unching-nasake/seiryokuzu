import { describe, expect, it, vi } from 'vitest';
import { BatchActionOutcome } from '../appHelpers';
import { SentBatchActionQueueItem } from '../useMultiSelectController';
import {
  dequeueActionResult,
  removeFailedActionFromQueue,
  takeBatchActionWaiter,
} from './actionQueueHelpers';

function makeItem(overrides: Partial<SentBatchActionQueueItem> & { id: number }): SentBatchActionQueueItem {
  return {
    x: 1,
    y: 2,
    mode: 0,
    colorId: 3,
    costAp: 1,
    costKnown: true,
    ...overrides,
  };
}

describe('actionQueueHelpers', () => {
  it('WS世代が一致しない actionResult / actionSendFailed はキューを変更せず無視する', () => {
    const queue = [makeItem({ id: 10, batchActionId: 100 })];

    expect(dequeueActionResult(queue, 1, 2)).toEqual({ ignored: true });
    expect(removeFailedActionFromQueue(queue, 1, 2, 10)).toEqual({ ignored: true });
  });

  it('物理接続番号が不一致または空キューの actionResult は無視して後続操作を消費しない', () => {
    const queue = [makeItem({ id: 20, batchActionId: 200, wsConnSeq: 2 })];

    expect(dequeueActionResult(queue, 3, 3, 1, 2)).toEqual({ ignored: true });
    expect(dequeueActionResult(queue, 3, 3, 1, null)).toEqual({ ignored: true });
    expect(dequeueActionResult([], 3, 3, 2, 2)).toEqual({ ignored: true });
    expect(dequeueActionResult(queue, 3, 3, 2, 2)).toEqual({
      ignored: false,
      sent: queue[0],
      nextQueue: [],
      timedOut: false,
      batchActionId: 200,
    });
  });

  it('actionResult で FIFO 先頭を取り出し、timedOut 時は batchActionId を返さない', () => {
    const first = makeItem({ id: 1, batchActionId: 101, timedOut: true });
    const second = makeItem({ id: 2, batchActionId: 102 });
    const r1 = dequeueActionResult([first, second], 3, 3);
    expect(r1).toEqual({
      ignored: false,
      sent: first,
      nextQueue: [second],
      timedOut: true,
      batchActionId: undefined,
    });

    if (r1.ignored) throw new Error('unexpected ignored');
    const r2 = dequeueActionResult(r1.nextQueue, undefined, 3);
    expect(r2).toEqual({
      ignored: false,
      sent: second,
      nextQueue: [],
      timedOut: false,
      batchActionId: 102,
    });
  });

  it('actionSendFailed は actionId 指定時に一致要素を除去し、未指定時は末尾を pop する', () => {
    const a = makeItem({ id: 1, batchActionId: 11 });
    const b = makeItem({ id: 2, batchActionId: 22 });
    const c = makeItem({ id: 3, batchActionId: 33 });

    const byId = removeFailedActionFromQueue([a, b, c], 4, 4, 2);
    expect(byId).toEqual({
      ignored: false,
      failedBatchId: 22,
      nextQueue: [a, c],
    });

    const byPop = removeFailedActionFromQueue([a, b], undefined, 4, undefined);
    expect(byPop).toEqual({
      ignored: false,
      failedBatchId: 22,
      nextQueue: [a],
    });

    expect(removeFailedActionFromQueue([], 4, 4, undefined)).toEqual({
      ignored: false,
      failedBatchId: undefined,
      nextQueue: [],
    });
  });

  it('takeBatchActionWaiter は取得と同時に Map から waiter を削除する', () => {
    const fn = vi.fn<(r: BatchActionOutcome) => void>();
    const waiters = new Map<number, (result: BatchActionOutcome) => void>([[55, fn]]);

    expect(takeBatchActionWaiter(waiters, undefined)).toBeUndefined();
    expect(takeBatchActionWaiter(waiters, 999)).toBeUndefined();
    expect(takeBatchActionWaiter(waiters, 55)).toBe(fn);
    expect(waiters.has(55)).toBe(false);
    expect(takeBatchActionWaiter(waiters, 55)).toBeUndefined();
  });
});

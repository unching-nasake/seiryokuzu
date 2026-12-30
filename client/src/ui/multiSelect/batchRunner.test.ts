import { batchRemoval } from './batchRemoval';
import { beginMapDevelopment, noteMapDevelopment } from '../../renderer/mapDevelopment';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CELL_BYTES } from '../../shared/protocol';
import { createBoardBuffers, sabBeginWrite, sabEndWrite } from '../../shared/sab';
import { DEFAULT_COST_CONFIG, type MultiSelectPlan } from '../../shared/multiPaint';
import type { BatchActionOutcome } from '../appHelpers';
import type { GlContextStatus } from '../hooks/glContextGuard';
import {
  executeMultiSelectBatch,
  sendBatchSingleAction,
  sleepCancelable,
  type MultiSelectBatchRunnerContext,
} from './batchRunner';
import type {
  MultiSelectControllerStateSnapshot,
  UnknownOutcomeBatchCell,
} from './types';

type SentActionItem = MultiSelectBatchRunnerContext['sentActionQueueRef']['current'][number];

describe('batchRunner helpers', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    if (typeof (globalThis as { window?: unknown }).window === 'undefined') {
      (globalThis as { window?: unknown }).window = globalThis;
    }
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('sleepCancelable は通常経過で true、キャンセル起床で即 false を返す', async () => {
    const cancelRef = { current: false };
    const wakeRef: { current: (() => void) | null } = { current: null };

    const normalPromise = sleepCancelable(500, cancelRef, wakeRef);
    expect(wakeRef.current).toBeTypeOf('function');
    vi.advanceTimersByTime(500);
    await expect(normalPromise).resolves.toBe(true);
    expect(wakeRef.current).toBeNull();

    const cancelPromise = sleepCancelable(500, cancelRef, wakeRef);
    cancelRef.current = true;
    wakeRef.current?.();
    await expect(cancelPromise).resolves.toBe(false);
    expect(wakeRef.current).toBeNull();
  });

  it('sendBatchSingleAction は netWorker 未初期化時に send_failed を返しキューを汚さない', async () => {
    const sentActionQueueRef = { current: [] as SentActionItem[] };
    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const res = await sendBatchSingleAction(
      {
        netWorkerRef: { current: null },
        nextActionIdRef: { current: 0 },
        batchActionWaitersRef,
        sentActionQueueRef,
        wsGenRef: { current: 1 },
      },
      3,
      4,
      0,
      1,
      2,
      false
    );
    expect(res.kind).toBe('send_failed');
    expect(sentActionQueueRef.current).toHaveLength(0);
    expect(batchActionWaitersRef.current.size).toBe(0);
  });

  it('sendBatchSingleAction は 10 秒タイムアウト時に FIFO 墓石を残し waiter を解放する', async () => {
    const postMessage = vi.fn();
    const sentActionQueueRef = { current: [] as SentActionItem[] };
    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };

    const p = sendBatchSingleAction(
      {
        netWorkerRef: { current: { postMessage } as unknown as Worker },
        nextActionIdRef: { current: 0 },
        batchActionWaitersRef,
        sentActionQueueRef,
        wsGenRef: { current: 7 },
      },
      10,
      20,
      0,
      5,
      3,
      true,
      42,
      4
    );

    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(batchActionWaitersRef.current.size).toBe(1);
    expect(sentActionQueueRef.current).toHaveLength(1);

    vi.advanceTimersByTime(10_000);
    const res = await p;
    expect(res.kind).toBe('timeout');
    expect(batchActionWaitersRef.current.size).toBe(0);
    expect(sentActionQueueRef.current[0]?.timedOut).toBe(true);
    expect(sentActionQueueRef.current[0]?.warTargetFactionId).toBe(4);
    expect(sentActionQueueRef.current[0]?.batchActionId).toBeUndefined();
  });

  it('sendBatchSingleAction は waiter 解決時にタイムアウトさせず ok を返す', async () => {
    const postMessage = vi.fn();
    const sentActionQueueRef = { current: [] as SentActionItem[] };
    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };

    const p = sendBatchSingleAction(
      {
        netWorkerRef: { current: { postMessage } as unknown as Worker },
        nextActionIdRef: { current: 0 },
        batchActionWaitersRef,
        sentActionQueueRef,
        wsGenRef: { current: 2 },
      },
      1,
      2,
      0,
      1,
      1,
      false
    );

    const waiter = batchActionWaitersRef.current.get(1);
    expect(waiter).toBeTypeOf('function');
    waiter?.({ kind: 'ok', ap: 99, costAp: 1 });
    await expect(p).resolves.toEqual({ kind: 'ok', ap: 99, costAp: 1 });

    // タイマー経過後も墓石にならないこと
    vi.advanceTimersByTime(15_000);
    expect(sentActionQueueRef.current[0]?.timedOut).toBeUndefined();
  });

  it('一括実行中の描画喪失は送信済み応答を反映した上で次マス・再試行を送信せず中断し、復旧後も自動再送しない', async () => {
    const bw = 4;
    const bh = 4;
    const rawCells = new Uint8Array(bw * bh * 8);
    // (0,0) と (1,0) を自領土・色1にして recolor 対象にする
    for (const x of [0, 1]) {
      const off = x * 8;
      rawCells[off] = 1;
      rawCells[off + 1] = 1;
      rawCells[off + 2] = 1;
      rawCells[off + 4] = 1;
    }
    const buffers = {
      boardWidth: bw,
      boardHeight: bh,
      sabEnabled: false,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: new ArrayBuffer(bw * bh * 4),
      rawCells,
      gpuTex: new Uint8Array(bw * bh * 4),
    };
    const sentMessages: Array<{ type: string; x?: number; y?: number; actionId?: number }> = [];
    const glContextStatusRef = { current: 'ok' as GlContextStatus };
    const glContextLossSeqRef = { current: 0 };
    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const removeMultiSelectCells = vi.fn();
    const addToast = vi.fn();

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buffers },
      netWorkerRef: {
        current: {
          postMessage: vi.fn((msg: { type: string; x?: number; y?: number; actionId?: number }) => {
            sentMessages.push(msg);
          }),
        } as unknown as Worker,
      },
      glContextStatusRef,
      glContextLossSeqRef,
      stateRef: {
        current: {
          boardWidth: bw,
          boardHeight: bh,
          user: { id: 1, faction_id: 1, ap: 50, permissions: { can_recolor: true } },
          factions: [{ id: 1, territory_count: 2 }],
          diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
          myWarSet: new Set(),
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 1,
          selectedColorId: 2,
          paintColorId: null,
        } as unknown as MultiSelectBatchRunnerContext['stateRef']['current'],
      },
      wsConnectedRef: { current: true },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan = {
      executable: [
        { key: 0, x: 0, y: 0, kind: 'recolor', costAp: 0, stepCount: 1, firstStepCostAp: 0, baseCostAp: 0, currentLayers: 1, targetLayers: 1, needsWar: false, warTargetFactionId: 0 },
        { key: 1, x: 1, y: 0, kind: 'recolor', costAp: 0, stepCount: 1, firstStepCostAp: 0, baseCostAp: 0, currentLayers: 1, targetLayers: 1, needsWar: false, warTargetFactionId: 0 },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 0,
      insufficientAp: false,
    } as unknown as Parameters<typeof executeMultiSelectBatch>[1];

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 1,
      colorId: 2,
      approvedWarFactionIds: new Set(),
    });

    // 1マス目送信直後に描画喪失 → すぐ復旧したとしても、1マス目の応答だけ反映して2マス目は送らない
    await Promise.resolve();
    expect(sentMessages.filter((m) => m.type === 'sendAction')).toHaveLength(1);
    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current += 1;
    glContextStatusRef.current = 'ok';

    // 1マス目の送信済み応答を解決
    batchActionWaitersRef.current.get(1)?.({ kind: 'ok', ap: 50, costAp: 0 });
    await runPromise;

    expect(sentMessages.filter((m) => m.type === 'sendAction')).toHaveLength(1);
    expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 0, y: 0 }]);
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('成功 1'), 'error');
  });

  it('送信間隔の待機中に切断されると「完了」ではなく中断エラーとして扱い未送信選択を保持する', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let y = 0; y < 6; y++) {
      for (let x = 0; x < 6; x++) {
        buf.rawCells[(y * 6 + x) * CELL_BYTES] = 1;
      }
    }
    // (0,0) は自勢力領土、(1,0),(2,0) は空き地
    buf.rawCells[0 * CELL_BYTES + 2] = 1;
    buf.rawCells[0 * CELL_BYTES + 4] = 1;

    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const sentActionQueueRef = { current: [] as SentActionItem[] };
    const wsConnectedRef = { current: true };
    const multiSelectCancelWakeRef: { current: ((reason?: string) => void) | null } = {
      current: null,
    };
    const selected = new Map([
      [1, { x: 1, y: 0, colorId: null }],
      [2, { x: 2, y: 0, colorId: null }],
      [3, { x: 3, y: 0, colorId: null }],
    ]);
    const removeMultiSelectCells = vi.fn((cells: Array<{ x: number; y: number }>) => {
      for (const c of cells) selected.delete(c.y * 6 + c.x);
      return cells.length;
    });
    const addToast = vi.fn();

    const netWorker = {
      postMessage: vi.fn((msg: { type: string; actionId?: number }) => {
        if (msg.type === 'sendAction' && msg.actionId !== undefined) {
          const waiter = batchActionWaitersRef.current.get(msg.actionId);
          if (waiter) {
            batchActionWaitersRef.current.delete(msg.actionId);
            queueMicrotask(() => waiter({ kind: 'ok', ap: 99, costAp: 1 }));
          }
        }
      }),
    };

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker as unknown as Worker },
      stateRef: {
        current: {
          boardWidth: 6,
          boardHeight: 6,
          user: {
            id: 1,
            username: 'u',
            faction_id: 1,
            ap: 100,
            max_ap: 100,
            is_admin: false,
            permissions: { can_recolor: true },
          } as unknown as MultiSelectBatchRunnerContext['stateRef']['current']['user'],
          factions: [{ id: 1 } as never],
          diplomacy: { wars: [], alliances: [] } as never,
          myWarSet: new Set<number>(),
          season: {
            season_id: 1,
            phase: 'active',
            game_rules: { max_layers: 10, paint_max_per_sec: 2, paint_burst: 1 },
          } as never,
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
        },
      },
      wsConnectedRef,
      wsGenRef: { current: 1 },
      sentActionQueueRef,
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef,
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: { current: selected },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 1, y: 0, key: 1, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
        { x: 2, y: 0, key: 2, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1 },
      ],
      skipped: [],
      alreadySatisfied: [{ x: 3, y: 0, key: 3, layers: 1 }],
      totalCostAp: 2,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 2, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set(),
    });

    // 1手目の応答を処理し、2手目前のインターバル待機に入らせる
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(multiSelectCancelWakeRef.current).toBeTypeOf('function');

    // 待機中に切断イベントが発生した状況を再現
    wsConnectedRef.current = false;
    multiSelectCancelWakeRef.current?.('サーバーとの接続が切断されました');

    await runPromise;

    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('一括塗りを停止しました: サーバーとの接続が切断されました'),
      'error'
    );
    // 1手目は完了したので選択から外れ、未送信の2手目と alreadySatisfied は保持される
    expect(selected.has(1)).toBe(false);
    expect(selected.has(2)).toBe(true);
    expect(selected.has(3)).toBe(true);
  });

  it('実行中に目標層到達済みだったマスの領有を失った場合、正常完了してもその選択は保持する', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let y = 0; y < 6; y++) {
      for (let x = 0; x < 6; x++) {
        buf.rawCells[(y * 6 + x) * CELL_BYTES] = 1;
      }
    }
    // (0,0) は自勢力1・1層・中核
    const homeOff = 0 * CELL_BYTES;
    buf.rawCells[homeOff + 1] = 1;
    buf.rawCells[homeOff + 2] = 1;
    buf.rawCells[homeOff + 3] = 1;
    buf.rawCells[homeOff + 4] = 1;
    // (1,0) は自勢力1・1層（目標2層へ補強する1ステップ）
    const stepOff = 1 * CELL_BYTES;
    buf.rawCells[stepOff + 1] = 1;
    buf.rawCells[stepOff + 2] = 1;
    buf.rawCells[stepOff + 4] = 1;
    // (2,0) は開始時点で自勢力1・目標2層到達済み（途中で奪われる）
    const lostOff = 2 * CELL_BYTES;
    buf.rawCells[lostOff + 1] = 1;
    buf.rawCells[lostOff + 2] = 2;
    buf.rawCells[lostOff + 4] = 1;
    // (3,0) は開始時点で自勢力1・目標2層到達済み（完了時点でも維持）
    const keptOff = 3 * CELL_BYTES;
    buf.rawCells[keptOff + 1] = 1;
    buf.rawCells[keptOff + 2] = 2;
    buf.rawCells[keptOff + 4] = 1;

    const selected = new Map<number, { x: number; y: number }>([
      [1, { x: 1, y: 0 }],
      [2, { x: 2, y: 0 }],
      [3, { x: 3, y: 0 }],
    ]);
    const batchActionWaitersRef = { current: new Map<number, (outcome: any) => void>() };
    let resolveFirstAction!: (outcome: any) => void;
    let firstActionSent!: () => void;
    const firstActionSentPromise = new Promise<void>((resolve) => {
      firstActionSent = resolve;
    });
    const netWorker = {
      postMessage: vi.fn((msg: any) => {
        if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
          const waiter = batchActionWaitersRef.current.get(msg.actionId);
          if (waiter) {
            resolveFirstAction = waiter;
            firstActionSent();
          }
        }
      }),
    };
    const removeMultiSelectCells = vi.fn((cells: Array<{ x: number; y: number }>) => {
      for (const c of cells) selected.delete(c.y * 6 + c.x);
      return cells.length;
    });
    const addToast = vi.fn();
    const ctx: any = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker },
      stateRef: {
        current: {
          boardWidth: 6,
          boardHeight: 6,
          user: {
            id: 1,
            username: 'u',
            faction_id: 1,
            ap: 10,
            max_ap: 100,
            is_admin: false,
            permissions: { can_recolor: true },
          },
          season: {
            season_id: 1,
            phase: 'active',
            cost_config: DEFAULT_COST_CONFIG,
            game_rules: { max_layers: 10, paint_max_per_sec: 10, paint_burst: 10 },
          },
          myFaction: { id: 1, color_id: 1 },
          factions: [{ id: 1 }],
          diplomacy: { wars: [], alliances: [] },
          myWarSet: new Set<number>(),
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
        },
      },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 1 },
      nextBatchIdRef: { current: 1 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: { current: selected },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 1, y: 0, key: 1, kind: 'reinforce', startLayers: 1, targetLayers: 2, actionCount: 1, costAp: 1, targetFactionId: 1, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
      ],
      skipped: [],
      alreadySatisfied: [
        { x: 2, y: 0, key: 2, layers: 2 },
        { x: 3, y: 0, key: 3, layers: 2 },
      ],
      totalCostAp: 1,
      targetLayers: 2,
      insufficientAp: false,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set(),
    });

    // (1,0) の送信完了を待ち、応答を保留している間に (2,0) が敵勢力2へ奪われた状態を作る
    await firstActionSentPromise;
    buf.rawCells[lostOff + 1] = 2;
    buf.rawCells[lostOff + 2] = 1;
    buf.rawCells[lostOff + 4] = 2;

    buf.rawCells[stepOff + 2] = 2;
    resolveFirstAction({ kind: 'ok', ap: 9, costAp: 1, appliedOwner: 1, appliedLayers: 2 });
    await runPromise;

    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('一括塗りを完了しました'), 'success');
    // (1,0) は完了して外れ、(3,0) は完了時も目標層2の自領土なので外れる。奪われた (2,0) だけ残る。
    expect(selected.has(1)).toBe(false);
    expect(selected.has(2)).toBe(true);
    expect(selected.has(3)).toBe(false);
  });

  it('盤面の再読待ち中にコスト設定が変更されたら送信せず中断する', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let y = 0; y < 6; y++) {
      for (let x = 0; x < 6; x++) {
        buf.rawCells[(y * 6 + x) * CELL_BYTES] = 1;
      }
    }
    buf.rawCells[0 * CELL_BYTES + 2] = 1;
    buf.rawCells[0 * CELL_BYTES + 4] = 1;
    // SeqLock を書込中（奇数）にして初回読取を失敗させ、30ms 再読待ちに入らせる
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 1;
    buf.ctrl = ctrl;

    const netWorker = { postMessage: vi.fn() };
    const addToast = vi.fn();
    const state = {
      boardWidth: 6,
      boardHeight: 6,
      user: {
        id: 1,
        username: 'u',
        faction_id: 1,
        ap: 100,
        max_ap: 100,
        is_admin: false,
        permissions: { can_recolor: true },
      },
      factions: [{ id: 1 }],
      diplomacy: { wars: [], alliances: [] },
      myWarSet: new Set<number>(),
      season: {
        season_id: 1,
        phase: 'active',
        cost_config: { claim_cost: 1 },
        game_rules: { max_layers: 10 },
      },
      actionMode: 0 as const,
      selectedColorId: 1,
      paintColorId: null,
    };

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker as unknown as Worker },
      stateRef: { current: state as unknown as MultiSelectBatchRunnerContext['stateRef']['current'] },
      wsConnectedRef: { current: true },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef: { current: new Map() },
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells: vi.fn(() => 0),
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 1, y: 0, key: 1, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
      ],
      skipped: [],
      totalCostAp: 1,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set(),
    });

    // 再読待ち中にサーバーから新コスト設定が届き、書込ロックが解除された状況を再現
    state.season = {
      ...state.season,
      cost_config: { claim_cost: 5 },
    };
    ctrl[0] = 2;

    vi.advanceTimersByTime(30);
    await runPromise;

    expect(netWorker.postMessage).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('コストまたは包囲ルール設定が変更されたため一括実行を中断しました'),
      'error'
    );
  });

  it('描画喪失中は一括実行を開始せず、実行中の喪失では未送信分を保持して中断する', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) {
      buf.rawCells[i * CELL_BYTES + 0] = 1; // 陸地
    }
    // (0,0) は自勢力領土、(1,0),(2,0) は空き地
    buf.rawCells[0 * CELL_BYTES + 2] = 1;
    buf.rawCells[0 * CELL_BYTES + 4] = 1;

    const netWorker = { postMessage: vi.fn() };
    const addToast = vi.fn();
    const removeMultiSelectCells = vi.fn(() => 1);
    const glContextStatusRef: { current: 'ok' | 'lost' | 'failed' } = { current: 'lost' };
    const state = {
      boardWidth: 6,
      boardHeight: 6,
      user: {
        id: 1,
        username: 'u',
        faction_id: 1,
        ap: 100,
        max_ap: 100,
        is_admin: false,
        permissions: { can_recolor: true },
      },
      factions: [{ id: 1 }],
      diplomacy: { wars: [], alliances: [] },
      myWarSet: new Set<number>(),
      season: {
        season_id: 1,
        phase: 'active',
        cost_config: { claim_cost: 1 },
        game_rules: { max_layers: 10 },
      },
      actionMode: 0 as const,
      selectedColorId: 1,
      paintColorId: null,
    };

    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker as unknown as Worker },
      stateRef: { current: state as unknown as MultiSelectBatchRunnerContext['stateRef']['current'] },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      glContextStatusRef,
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 1, y: 0, key: 1, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
        { x: 2, y: 0, key: 2, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1 },
      ],
      skipped: [],
      totalCostAp: 2,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 2, reinforce: 0, capture: 0, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    // 1. 開始時に描画喪失中なら送信しない
    await executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set(),
    });
    expect(netWorker.postMessage).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith('マップの描画復旧待ちのため操作できません', 'info');

    // 2. 1マス目送信後に描画喪失すると、2マス目は送信せず未送信分を選択に残して中断する
    addToast.mockClear();
    glContextStatusRef.current = 'ok';
    netWorker.postMessage.mockImplementation((msg: { type?: string; actionId?: number }) => {
      if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
        const waiter = batchActionWaitersRef.current.get(msg.actionId);
        if (waiter) {
          batchActionWaitersRef.current.delete(msg.actionId);
          // 1マス目成功後に描画喪失した状況を再現
          glContextStatusRef.current = 'lost';
          waiter({ kind: 'ok', ap: 99 });
        }
      }
    });

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set(),
    });
    await vi.runAllTimersAsync();
    await runPromise;

    const sendCalls = netWorker.postMessage.mock.calls.filter(
      (c) => (c[0] as { type?: string })?.type === 'sendAction'
    );
    expect(sendCalls).toHaveLength(1);
    expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 1, y: 0 }]);
    expect(removeMultiSelectCells).not.toHaveBeenCalledWith([{ x: 2, y: 0 }]);
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('マップの描画が中断されたため一括実行を中断しました'),
      'error'
    );
  });

  it.each(['同一', '本人', '所属', '接続', 'セッション'])('通常マス成功後の中断でも同一の操作元だけが割引確定を待つ (%s)', async change => {
    const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) {
      buf.rawCells[i * CELL_BYTES + 0] = 1; // 陸地
    }
    // (0,0) 自勢力領土、(1,0) 空き地（通常マス）、(2,0) 敵領土（計画上は割引マス扱い）
    buf.rawCells[0 * CELL_BYTES + 2] = 1;
    buf.rawCells[0 * CELL_BYTES + 4] = 1;
    buf.rawCells[2 * CELL_BYTES + 2] = 1;
    buf.rawCells[2 * CELL_BYTES + 4] = 2;

    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const multiSelectCancelRef = { current: false };
    const onEncirclementBatchEnded = vi.fn();
    const netWorker = {
      postMessage: vi.fn((msg: { type?: string; actionId?: number }) => {
        if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
          const waiter = batchActionWaitersRef.current.get(msg.actionId);
          if (waiter) {
            batchActionWaitersRef.current.delete(msg.actionId);
            // 通常マス 1 件目が成功した直後にユーザー中止（2 マス目の割引マスには未到達）
            multiSelectCancelRef.current = true;
            waiter({ kind: 'ok', ap: 99, costAp: 1 });
            if (change === '本人') state.user.id++;
            if (change === '所属') state.user.faction_id++;
            if (change === '接続') ctx.wsGenRef.current++;
            if (change === 'セッション') state.user.logout_id = 'new';
          }
        }
      }),
    };

    const state = {
      boardWidth: 6,
      boardHeight: 6,
      user: {
        id: 1,
        username: 'u', logout_id: 'old',
        faction_id: 1,
        ap: 100,
        max_ap: 100,
        is_admin: false,
        permissions: { can_recolor: true },
      },
      factions: [{ id: 1 }, { id: 2 }],
      diplomacy: { wars: [{ faction_a: 1, faction_b: 2 }], alliances: [] },
      myWarSet: new Set<number>([2]),
      season: {
        season_id: 1,
        phase: 'active',
        cost_config: { claim_cost: 1, encirclement_attack_discount_pct: 30 },
        game_rules: { max_layers: 10 },
      },
      actionMode: 0 as const,
      selectedColorId: 1,
      paintColorId: null,
    };

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker as unknown as Worker },
      stateRef: { current: state as unknown as MultiSelectBatchRunnerContext['stateRef']['current'] },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      glContextStatusRef: { current: 'ok' },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef,
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells: vi.fn(() => 1),
      scheduleMultiSelectPlan: vi.fn(),
      onEncirclementBatchEnded,
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 1, y: 0, key: 1, kind: 'claim', costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
        { x: 2, y: 0, key: 2, kind: 'capture', costAp: 1, targetFactionId: 2, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1, encirclementBonusPct: 30 },
      ],
      skipped: [],
      totalCostAp: 2,
      targetLayers: null,
      insufficientAp: false,
      counts: { claim: 1, reinforce: 0, capture: 1, recolor: 0 },
      warTargets: [],
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      encirclementBonusCount: 1,
      reorderedForAdjacency: false,
    };

    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set([2]),
    });
    await vi.runAllTimersAsync();
    await runPromise;

    const sendCalls = netWorker.postMessage.mock.calls.filter(
      (c) => (c[0] as { type?: string })?.type === 'sendAction'
    );
    const batchEndCalls = netWorker.postMessage.mock.calls.filter(
      (c) => (c[0] as { type?: string })?.type === 'sendBatchEnd'
    );
    expect(sendCalls).toHaveLength(1);
    expect(batchEndCalls).toHaveLength(1);
    // 事前見積もりに頼らずサーバーの OP_BATCH_END 確定残高通知を待つ
    expect(onEncirclementBatchEnded).toHaveBeenCalledTimes(change === '同一' ? 1 : 0);
  });

  it('クライアントの事前見積もりと実判定が食い違うケースでも塗り成功時は OP_BATCH_END の確定残高通知を待つ', async () => {
    const runCase = async (opts: {
      encircled: boolean;
      elapsedTicks: number;
      actualCostAp: number;
      plannedCostAp: number;
      plannedBonusPct?: number;
    }) => {
      const buf = createBoardBuffers(6, 6);
      for (let i = 0; i < 36; i++) {
        buf.rawCells[i * CELL_BYTES + 0] = 1; // 陸地
      }
      // (2,2) を敵(2) 1層とし、包囲ケースでは四方 (2,1),(2,3),(1,2),(3,2) を自勢力(1) で囲む
      buf.rawCells[(2 * 6 + 2) * CELL_BYTES + 2] = 1;
      buf.rawCells[(2 * 6 + 2) * CELL_BYTES + 4] = 2;
      const ownNeighbors = opts.encircled
        ? [
            [1, 1],
            [2, 1],
            [3, 1],
            [1, 2],
            [3, 2],
            [1, 3],
            [2, 3],
            [3, 3],
          ]
        : [[1, 2]];
      for (const [nx, ny] of ownNeighbors) {
        buf.rawCells[(ny * 6 + nx) * CELL_BYTES + 2] = 1;
        buf.rawCells[(ny * 6 + nx) * CELL_BYTES + 4] = 1;
      }
      // 敵(2)の中核を (5,5) に配置して (2,2) が中核から分断された包囲状態になるようにする
      buf.rawCells[(5 * 6 + 5) * CELL_BYTES + 2] = 1;
      buf.rawCells[(5 * 6 + 5) * CELL_BYTES + 3] = 1; // is_core
      buf.rawCells[(5 * 6 + 5) * CELL_BYTES + 4] = 2;
      // 非包囲ケースでは敵(2)の隣接マス (3,2) も中核にして包囲されないようにする
      if (!opts.encircled) {
        buf.rawCells[(2 * 6 + 3) * CELL_BYTES + 2] = 1;
        buf.rawCells[(2 * 6 + 3) * CELL_BYTES + 3] = 1; // is_core
        buf.rawCells[(2 * 6 + 3) * CELL_BYTES + 4] = 2;
      }

      const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
      const onEncirclementBatchEnded = vi.fn();
      const netWorker = {
        postMessage: vi.fn((msg: { type?: string; actionId?: number }) => {
          if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
            const waiter = batchActionWaitersRef.current.get(msg.actionId);
            if (waiter) {
              batchActionWaitersRef.current.delete(msg.actionId);
              waiter({ kind: 'ok', ap: 99, costAp: opts.actualCostAp });
            }
          }
        }),
      };

      const encirclementTicksMap = new Map<number, { ownerFactionId: number; ticks: number }>();
      if (opts.elapsedTicks > 0) {
        encirclementTicksMap.set(2 * 6 + 2, { ownerFactionId: 2, ticks: opts.elapsedTicks });
      }

      const ctx: MultiSelectBatchRunnerContext = {
        buffersRef: { current: buf },
        encirclementTicksMapRef: { current: encirclementTicksMap },
        netWorkerRef: { current: netWorker as unknown as Worker },
        stateRef: {
          current: {
            boardWidth: 6,
            boardHeight: 6,
            user: {
              id: 1,
              username: 'u',
              faction_id: 1,
              ap: 100,
              max_ap: 100,
              is_admin: false,
              permissions: { can_recolor: true },
            },
            factions: [{ id: 1 }, { id: 2 }],
            diplomacy: { wars: [{ faction_a: 1, faction_b: 2 }], alliances: [] },
            myWarSet: new Set<number>([2]),
            season: {
              season_id: 1,
              phase: 'active',
              cost_config: {
                claim_cost: 1,
                reinforce_cost: 1,
                enemy_normal_multiplier: 1,
                encirclement_attack_discount_pct: 30,
              },
              game_rules: { max_layers: 10, encirclement_capture_ticks: 12 },
            },
            actionMode: 0 as const,
            selectedColorId: 1,
            paintColorId: null,
          } as unknown as MultiSelectBatchRunnerContext['stateRef']['current'],
        },
        wsConnectedRef: { current: true },
        boardSyncedRef: { current: true },
        glContextStatusRef: { current: 'ok' },
        wsGenRef: { current: 1 },
        sentActionQueueRef: { current: [] },
        nextActionIdRef: { current: 0 },
        nextBatchIdRef: { current: 0 },
        batchActionWaitersRef,
        timelapseModeRef: { current: false },
        unmountedRef: { current: false },
        multiSelectActiveRef: { current: true },
        multiSelectRunningRef: { current: false },
        multiSelectCancelRef: { current: false },
        multiSelectCancelWakeRef: { current: null },
        multiSelectCurrentCellRef: { current: null },
        setMultiSelectRunning: vi.fn(),
        setMultiSelectProgress: vi.fn(),
        setPendingBatchWar: vi.fn(),
        addToast: vi.fn(),
        requestOverlayRedraw: vi.fn(),
        refreshFactionsNow: vi.fn(),
        removeMultiSelectCells: vi.fn(() => 1),
        scheduleMultiSelectPlan: vi.fn(),
        onEncirclementBatchEnded,
      };

      const plan: MultiSelectPlan = {
        executable: [
          {
            x: 2,
            y: 2,
            key: 2 * 6 + 2,
            kind: 'capture',
            costAp: opts.plannedCostAp,
            costBeforeDiscount: opts.plannedCostAp,
            targetFactionId: 2,
            needsWarConfirm: false,
            colorId: null,
            isEnclave: false,
            coreDistance: 1,
            coreDistanceAddedAp: 0,
            order: 0,
            ...(opts.plannedBonusPct ? { encirclementBonusPct: opts.plannedBonusPct } : {}),
          },
        ],
        skipped: [],
        totalCostAp: opts.plannedCostAp,
        targetLayers: null,
        insufficientAp: false,
        counts: { claim: 0, reinforce: 0, capture: 1, recolor: 0 },
        warTargets: [],
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        encirclementBonusCount: opts.plannedBonusPct ? 1 : 0,
        reorderedForAdjacency: false,
      };

      const p = executeMultiSelectBatch(ctx, plan, {
        mode: 0,
        colorId: 1,
        approvedWarFactionIds: new Set([2]),
      });
      await vi.runAllTimersAsync();
      await p;
      return {
        sendCount: netWorker.postMessage.mock.calls.filter(
          (c) => (c[0] as { type?: string })?.type === 'sendAction'
        ).length,
        endedCalled: onEncirclementBatchEnded.mock.calls.length,
      };
    };

    // 1. クライアント事前見積もりが実効 0% でも、サーバー実判定との食い違いに備え OP_BATCH_END 確定通知を待つ
    const zeroPct = await runCase({
      encircled: true,
      elapsedTicks: 0,
      actualCostAp: 2,
      plannedCostAp: 2,
    });
    expect(zeroPct).toEqual({ sendCount: 1, endedCalled: 1 });

    // 2. 非包囲見積もりで実費が低下したケースでも、クライアント推測で確定扱いにせず OP_BATCH_END 確定通知を待つ
    const nonDiscountDrop = await runCase({
      encircled: false,
      elapsedTicks: 0,
      actualCostAp: 1,
      plannedCostAp: 2,
    });
    expect(nonDiscountDrop).toEqual({ sendCount: 1, endedCalled: 1 });

    // 3. 実効 30% の包囲割引が適用され、丸めで実費が同額（1 AP）のケースでも OP_BATCH_END 確定通知を待つ
    const roundedSameCost = await runCase({
      encircled: true,
      elapsedTicks: 11,
      actualCostAp: 1,
      plannedCostAp: 2,
      plannedBonusPct: 30,
    });
    expect(roundedSameCost).toEqual({ sendCount: 1, endedCalled: 1 });
  });

  it('結果不明（タイムアウト）になったマスは未送信分から分離して記録し、未送信分の選択を保持する', async () => {
    vi.useFakeTimers();
    try {
      const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) buf.rawCells[i * CELL_BYTES] = 1;
      // (1,1) を自領にして (2,1), (3,1) を空き地として連続実行
      buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 2] = 1;
      buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 4] = 1;

      const selectedCells = new Map([
        [1 * 6 + 2, { x: 2, y: 1 }],
        [1 * 6 + 3, { x: 3, y: 1 }],
      ]);
      const unknownBatchCellsRef = {
        current: new Map<string, import('./types').UnknownOutcomeBatchCell>(),
      };
      const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
      const netWorker = { postMessage: vi.fn() }; // 応答を返さずタイムアウトさせる

      const ctx: MultiSelectBatchRunnerContext = {
        buffersRef: { current: buf },
        netWorkerRef: { current: netWorker as unknown as Worker },
        stateRef: {
          current: {
            boardWidth: 6,
            boardHeight: 6,
            user: {
              id: 1,
              username: 'u',
              faction_id: 1,
              ap: 20,
              max_ap: 20,
              auto_paint_enabled: false,
              permissions: {
                is_leader: true,
                is_vice_leader: false,
                can_declare_war: true,
                can_ceasefire: true,
                can_manage_members: true,
                can_recolor: true,
              },
              incoming_join_requests: [],
              outgoing_join_request_faction_ids: [],
            },
            factions: [{ id: 1, name: 'F1', color_id: 1, territory_count: 1, core_count: 1, member_count: 1, leader_user_id: 1, leader_name: 'u', allow_auto_paint: true, allow_member_declare_war: true, allow_member_recolor: true }],
            diplomacy: { wars: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] },
            myWarSet: new Set<number>(),
            season: {
              season_id: 1,
              phase: 'active',
              started_at: '2026-01-01T00:00:00Z',
              end_at: null,
              board_width: 6,
              board_height: 6,
              cost_config: {
                claim_cost: 1,
                reinforce_cost: 1,
                attack_normal_cost: 2,
                attack_core_cost: 3,
                enclave_cost: 2,
                core_distance_threshold: 0,
                core_distance_rate: 0,
              },
            },
            actionMode: 0,
            selectedColorId: 1,
            paintColorId: null,
          } as unknown as MultiSelectBatchRunnerContext['stateRef']['current'],
        },
        wsConnectedRef: { current: true },
        boardSyncedRef: { current: true },
        wsGenRef: { current: 5 },
        sentActionQueueRef: { current: [] },
        nextActionIdRef: { current: 0 },
        nextBatchIdRef: { current: 0 },
        batchActionWaitersRef,
        timelapseModeRef: { current: false },
        unmountedRef: { current: false },
        multiSelectActiveRef: { current: true },
        multiSelectRunningRef: { current: false },
        multiSelectCancelRef: { current: false },
        multiSelectCancelWakeRef: { current: null },
        multiSelectCurrentCellRef: { current: null },
        multiSelectCellsRef: { current: selectedCells },
        multiSelectSelectionGenRef: { current: 7 },
        unknownBatchCellsRef,
        setMultiSelectRunning: vi.fn(),
        setMultiSelectProgress: vi.fn(),
        setPendingBatchWar: vi.fn(),
        addToast: vi.fn(),
        requestOverlayRedraw: vi.fn(),
        refreshFactionsNow: vi.fn(),
        removeMultiSelectCells: vi.fn((cells) => {
          let removed = 0;
          for (const c of cells) {
            if (selectedCells.delete(c.y * 6 + c.x)) removed += 1;
          }
          return removed;
        }),
        scheduleMultiSelectPlan: vi.fn(),
      };

      const plan: MultiSelectPlan = {
        executable: [
          { x: 2, y: 1, key: 1 * 6 + 2, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
          { x: 3, y: 1, key: 1 * 6 + 3, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1 },
        ],
        skipped: [],
        alreadySatisfied: [],
        warTargets: [],
        totalCostAp: 2,
        insufficientAp: false,
        targetLayers: null,
        counts: { claim: 2, reinforce: 0, capture: 0, recolor: 0 },
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        reorderedForAdjacency: false,
      };

      const runPromise = executeMultiSelectBatch(ctx, plan, {
        mode: 0,
        colorId: 1,
        approvedWarFactionIds: new Set<number>(),
      });
      await vi.advanceTimersByTimeAsync(10_500);
      await runPromise;

      // タイムアウトした (2,1) だけ選択から分離されて unknownBatchCellsRef に入り、未送信の (3,1) は選択に残る
      expect(selectedCells.has(1 * 6 + 2)).toBe(false);
      expect(selectedCells.has(1 * 6 + 3)).toBe(true);
      expect(unknownBatchCellsRef.current.get('2,1')).toEqual(
        expect.objectContaining({ x: 2, y: 1, wsGen: 5, selectionGen: 7 })
      );
      expect(unknownBatchCellsRef.current.has('3,1')).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('指定色（ID 0 を含む）の一括塗りは can_recolor 喪失時に通常塗りへ変えず停止し、色指定なしは継続する', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) buf.rawCells[i * CELL_BYTES] = 1;
    buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 2] = 1;
    buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 4] = 1;

    const selectedCells = new Map([
      [1 * 6 + 2, { x: 2, y: 1, colorId: 0 }],
      [1 * 6 + 3, { x: 3, y: 1, colorId: 0 }],
    ]);
    const sentModes: Array<{ x: number; y: number; mode: number; colorId: number }> = [];
    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const netWorker = {
      postMessage: vi.fn((msg: { type?: string; actionId?: number; x?: number; y?: number; mode?: number; colorId?: number }) => {
        if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
          sentModes.push({ x: msg.x!, y: msg.y!, mode: msg.mode!, colorId: msg.colorId! });
          const waiter = batchActionWaitersRef.current.get(msg.actionId);
          if (waiter) {
            batchActionWaitersRef.current.delete(msg.actionId);
            waiter({ kind: 'ok', ap: 19, costAp: 1 });
          }
        }
      }),
    };

    const userObj = {
      id: 1,
      username: 'u',
      faction_id: 1,
      ap: 20,
      max_ap: 20,
      auto_paint_enabled: false,
      permissions: {
        is_leader: false,
        is_vice_leader: false,
        can_declare_war: true,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: false, // 権限喪失状態
      },
      incoming_join_requests: [],
      outgoing_join_request_faction_ids: [],
    };

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker as unknown as Worker },
      stateRef: {
        current: {
          boardWidth: 6,
          boardHeight: 6,
          user: userObj,
          factions: [{ id: 1, name: 'F1', color_id: 1, territory_count: 1, core_count: 1, member_count: 1, leader_user_id: 2, leader_name: 'L', allow_auto_paint: true, allow_member_declare_war: true, allow_member_recolor: false }],
          diplomacy: { wars: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] },
          myWarSet: new Set<number>(),
          season: {
            season_id: 1,
            phase: 'active',
            started_at: '2026-01-01T00:00:00Z',
            end_at: null,
            board_width: 6,
            board_height: 6,
            cost_config: {
              claim_cost: 1,
              reinforce_cost: 1,
              attack_normal_cost: 2,
              attack_core_cost: 3,
              enclave_cost: 2,
              core_distance_threshold: 0,
              core_distance_rate: 0,
            },
          },
          actionMode: 0,
          selectedColorId: 0,
          paintColorId: 0,
        } as unknown as MultiSelectBatchRunnerContext['stateRef']['current'],
      },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: { current: selectedCells },
      multiSelectSelectionGenRef: { current: 1 },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells: vi.fn((cells) => {
        let removed = 0;
        for (const c of cells) {
          if (selectedCells.delete(c.y * 6 + c.x)) removed += 1;
        }
        return removed;
      }),
      scheduleMultiSelectPlan: vi.fn(),
    };

    const coloredPlan: MultiSelectPlan = {
      executable: [
        { x: 2, y: 1, key: 1 * 6 + 2, kind: 'claim', colorId: 0, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
        { x: 3, y: 1, key: 1 * 6 + 3, kind: 'claim', colorId: 0, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1 },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 2,
      insufficientAp: false,
      targetLayers: null,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    await executeMultiSelectBatch(ctx, coloredPlan, {
      mode: 0,
      colorId: 0,
      approvedWarFactionIds: new Set<number>(),
    });

    // 1手も送信されず、未送信分（2マスとも）が保持される
    expect(sentModes).toEqual([]);
    expect(selectedCells.size).toBe(2);

    // 色指定なし（colorId: null）の正当な塗りは can_recolor === false でも通常塗り（mode 0）で成功する
    const plainSelected = new Map([[1 * 6 + 2, { x: 2, y: 1 }]]);
    ctx.multiSelectCellsRef = { current: plainSelected };
    ctx.removeMultiSelectCells = vi.fn((cells) => {
      let removed = 0;
      for (const c of cells) {
        if (plainSelected.delete(c.y * 6 + c.x)) removed += 1;
      }
      return removed;
    });
    const plainPlan: MultiSelectPlan = {
      executable: [
        { x: 2, y: 1, key: 1 * 6 + 2, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 1,
      insufficientAp: false,
      targetLayers: null,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };
    await executeMultiSelectBatch(ctx, plainPlan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set<number>(),
    });
    expect(sentModes).toEqual([{ x: 2, y: 1, mode: 0, colorId: 0 }]);
    expect(plainSelected.size).toBe(0);
  });

  function createBatchFixture(reply: (msg: Record<string, unknown>) => BatchActionOutcome) {
    const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) buf.rawCells[i * CELL_BYTES] = 1; // 陸地
    // (1,1) に自勢力1の中核を配置
    const coreIdx = 1 * 6 + 1;
    buf.rawCells[coreIdx * CELL_BYTES + 0] = 0x01 | 0x02;
    buf.rawCells[coreIdx * CELL_BYTES + 2] = 1;
    buf.rawCells[coreIdx * CELL_BYTES + 4] = 1;

    const batchActionWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const posted: Array<Record<string, unknown>> = [];
    const addToast = vi.fn();
    const selectedCells = new Map([
      [1 * 6 + 2, { x: 2, y: 1 }],
      [1 * 6 + 3, { x: 3, y: 1 }],
    ]);

    const postMessage = vi.fn((msg: Record<string, unknown>) => {
      posted.push(msg);
      if (msg.type === 'sendAction') {
        const waiter = batchActionWaitersRef.current.get(msg.actionId as number);
        batchActionWaitersRef.current.delete(msg.actionId as number);
        waiter?.(reply(msg));
      }
    });

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      stateRef: {
        current: {
          boardWidth: 6,
          boardHeight: 6,
          user: {
            id: 1,
            username: 'u1',
            ap: 100,
            max_ap: 100,
            faction_id: 1,
            permissions: { can_recolor: true },
          },
          factions: [{ id: 1, name: 'F1', color_id: 1, territory_count: 1, core_count: 1, member_count: 1, leader_user_id: 1, leader_name: 'u1', allow_auto_paint: true, allow_member_declare_war: true, allow_member_recolor: true }],
          diplomacy: { wars: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] },
          myWarSet: new Set<number>(),
          season: {
            season_id: 1,
            phase: 'active',
            started_at: '2026-01-01T00:00:00Z',
            end_at: null,
            board_width: 6,
            board_height: 6,
            cost_config: {
              claim_cost: 1,
              reinforce_cost: 1,
              attack_normal_cost: 2,
              attack_core_cost: 3,
              enclave_cost: 2,
              core_distance_threshold: 0,
              core_distance_rate: 0,
            },
          },
          actionMode: 0,
          selectedColorId: 0,
          paintColorId: 0,
        } as unknown as MultiSelectBatchRunnerContext['stateRef']['current'],
      },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      batchActionWaitersRef,
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: { current: selectedCells },
      multiSelectSelectionGenRef: { current: 1 },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      requestOverlayRedraw: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells: vi.fn(() => 0),
      scheduleMultiSelectPlan: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 2, y: 1, key: 1 * 6 + 2, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
        { x: 3, y: 1, key: 1 * 6 + 3, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 2, coreDistanceAddedAp: 0, order: 1 },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 2,
      insufficientAp: false,
      targetLayers: 1,
      counts: { claim: 2, reinforce: 0, capture: 0, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    return { ctx, plan, posted, addToast, buf };
  }

  it.each(['ack', 'skip', 'cancel', 'disconnect'])('10万件の色変更で確定分だけ解除する %s', async mode => {
    const { ctx, plan } = createBatchFixture(() => { throw Error(); });
    const buf = createBoardBuffers(1000, 100);
    ctx.buffersRef.current = buf;
    Object.assign(ctx.stateRef.current, { boardWidth:1000, boardHeight:100, actionMode:1, selectedColorId:3 });
    const selected = new Map<number, { x:number; y:number }>();
    plan.executable = Array.from({ length:100000 }, (_, key) => {
      const cell = { x:key%1000, y:Math.floor(key/1000) };
      selected.set(key, cell);
      buf.rawCells.set([1, mode === 'skip' || mode === 'cancel' ? 3 : 1, 1, 0, 1], key*CELL_BYTES);
      return { ...plan.executable[0], ...cell, key, kind:'recolor', costAp:0, targetFactionId:1 };
    });
    const ref = { current:selected };
    ctx.multiSelectCellsRef = ref;
    const publish = vi.fn();
    ctx.removeMultiSelectCells = batchRemoval(ref, ctx.multiSelectSelectionGenRef!, 1000, publish, () => {});
    ctx.setMultiSelectProgress = ctx.requestOverlayRedraw = () => {};
    let sent = 0;
    ctx.netWorkerRef.current = { postMessage(msg: { type:string; actionId:number }) {
      if (msg.type !== 'sendAction') return;
      const waiters = ctx.batchActionWaitersRef.current;
      const reply = waiters.get(msg.actionId)!;
      waiters.delete(msg.actionId);
      ctx.sentActionQueueRef.current.length = 0;
      sent++;
      reply({ kind:'ok', ap:100, costAp:0 });
      if (mode === 'disconnect' && sent === 512) ctx.wsConnectedRef.current = false;
    } } as unknown as Worker;
    const timer = vi.spyOn(window, 'setTimeout').mockImplementation(((fn: () => void, delay:number) => {
      if (delay < 10000) Promise.resolve().then(() => {
        if (mode === 'cancel') ctx.multiSelectCancelRef.current = true;
        fn();
      });
      return 1;
    }) as typeof window.setTimeout);
    try {
      await executeMultiSelectBatch(ctx, plan, { mode:1, colorId:3, approvedWarFactionIds:new Set() });
      const done = mode === 'cancel' ? 256 : mode === 'disconnect' ? 512 : 100000;
      expect(publish).toHaveBeenCalledTimes(1);
      expect(ref.current.size).toBe(100000-done);
      expect(ref.current.keys().next().value).toBe(done === 100000 ? undefined : done);
      expect(sent).toBe(mode === 'skip' || mode === 'cancel' ? 0 : done);
    } finally { timer.mockRestore(); }
  }, 30000);

  it.each([0, 60, null])('同盟国の先行取得が反映された時点で包囲を再判定する（反映まで %s ms）', async delay => {
    const { ctx, plan, posted, buf } = createBatchFixture(msg => {
      if (msg.x === 2 && delay !== null) {
        const reflect = () => {
          sabBeginWrite(buf.ctrl);
          buf.rawCells[8 * CELL_BYTES + 4] = 3;
          sabEndWrite(buf.ctrl);
          buf.fallbackRev = (buf.fallbackRev ?? 0) + 1;
        };
        if (delay) setTimeout(reflect, delay);
        else reflect();
      }
      return { kind: 'ok', ap: 90, costAp: msg.x === 2 ? 1 : 3, appliedOwner: 3, appliedLayers: 1 };
    });
    const state = ctx.stateRef.current;
    state.myWarSet = new Set([2]);
    const member = { name: 'A', alliance_id: 7, leader: 1, attacking: 1, joined: 1, alive: 1, captured: 0, lost: 0 };
    Object.assign(state.diplomacy, {
      alliances: [{ id: 7, members: [1, 3] }],
      campaigns: [{ id: 5, members: [{ ...member, id: 1 }, { ...member, id: 3 }] }],
      wars: [1, 3].map(id => ({ war_id: 5, faction_a: id, faction_b: 2 })),
    });
    Object.assign(state.season, {
      game_rules: { encirclement_capture_ticks: 0 },
      cost_config: {
        ...DEFAULT_COST_CONFIG, claim_cost: 1, enemy_normal_multiplier: 1,
        encirclement_attack_discount_pct: 50, core_distance_rate: 0,
      },
    });
    // 敵中核(1,1)から(3,1)までの補給路を、同盟国が(2,1)を奪って遮断する。
    for (let i = 0; i < 36; i++) {
      const off = i * CELL_BYTES;
      buf.rawCells[off + 2] = i === 9 ? 6 : 1;
      buf.rawCells[off + 3] = i === 7 ? 1 : 0;
      buf.rawCells[off + 4] = i >= 7 && i <= 9 ? 2 : 3;
    }
    for (const item of plan.executable) {
      Object.assign(item, { kind: 'capture', targetFactionId: 2, supportOwner: 3 });
    }
    Object.assign(plan.executable[1], { costAp: 3, baseCostAp: 6, costBeforeDiscount: 6, encirclementBonusPct: 50 });
    plan.totalCostAp = plan.executable.reduce((sum, item) => sum + item.costAp, 0);
    const run = executeMultiSelectBatch(ctx, plan, {
      mode: 0, colorId: 0, approvedWarFactionIds: new Set(),
    });
    await vi.runAllTimersAsync();
    await run;
    const actions = posted.filter(m => m.type === 'sendAction');
    expect(actions).toHaveLength(delay === null ? 1 : 2);
    if (delay !== null) expect(actions[1]).toMatchObject({ x: 3, warMaxCostAp: 3 });
  });

  it('同じ宗主国への先行宣戦が成功した後だけ確認相手から除く', async () => {
    const { computeWarScopeVersion } = await import('../../shared/diplomacy');
    const { ctx, plan, posted, buf } = createBatchFixture(() => ({
      kind: 'ok', ap: 99, costAp: 1, appliedOwner: 1, appliedLayers: 1,
    }));
    for (const [i, item] of plan.executable.entries()) {
      buf.rawCells[item.key * CELL_BYTES + 2] = 1;
      buf.rawCells[item.key * CELL_BYTES + 4] = i + 2;
      Object.assign(item, { kind: 'capture', targetFactionId: i + 2, needsWarConfirm: true });
    }
    const run = executeMultiSelectBatch(ctx, plan, {
      mode: 0, colorId: 0, approvedWarFactionIds: new Set([2, 3]),
      approvedWarScopes: new Map([2, 3].map(id => [id, { immediate: [id, 4], waiting: [] }])),
    });
    await vi.runAllTimersAsync();
    await run;
    expect(posted.filter(m => m.type === 'sendAction').map(m => m.warScopeVersion))
      .toEqual([computeWarScopeVersion([2, 4], []), computeWarScopeVersion([3], [])]);
  });

  it.each([true, false])('保護中の同盟員は先行開戦の参戦反映後だけ送信する（反映 %s）', async (joined) => {
    const { ctx, plan, posted, buf } = createBatchFixture(() => ({
      kind: 'ok', ap: 99, costAp: 1,
    }));
    for (const [i, item] of plan.executable.entries()) {
      const fid = i + 2;
      buf.rawCells[item.key * CELL_BYTES + 2] = 1;
      buf.rawCells[item.key * CELL_BYTES + 4] = fid;
      Object.assign(item, {
        kind: 'capture', targetFactionId: fid, needsWarConfirm: i === 0, requiresAutoJoin: i === 1,
      });
    }
    const run = executeMultiSelectBatch(ctx, plan, {
      mode: 0, colorId: 0, approvedWarFactionIds: new Set([2]),
    });
    const actions = () => posted.filter(m => m.type === 'sendAction');
    await vi.advanceTimersByTimeAsync(150);
    expect(actions()).toHaveLength(1);
    expect(actions()[0]).toMatchObject({ confirmWar: true, warTargetFactionId: 2 });
    if (joined) ctx.stateRef.current.myWarSet = new Set([2, 3]);
    await vi.runAllTimersAsync();
    await run;
    expect(actions()).toHaveLength(joined ? 2 : 1);
    if (joined) expect(actions()[1]).toMatchObject({ x: 3, confirmWar: false });
  });

  it('開戦確認なしでも上限を送り、見積もり超過時は選択を残して再計画する', async () => {
    const { ctx, plan, posted } = createBatchFixture(() => ({
      kind: 'error', ap: 100, message: '消費APが見積もりを超えました。再見積もりしてください',
    }));
    plan.executable.length = 1;
    await executeMultiSelectBatch(ctx, plan, {
      mode: 0, colorId: 0, approvedWarFactionIds: new Set(),
    });
    expect(posted.find(m => m.type === 'sendAction')).toMatchObject({
      confirmWar: false, warMaxCostAp: 1,
    });
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.scheduleMultiSelectPlan).toHaveBeenCalled();
  });

  it('新→旧→新接続で空き地3層は取得前に対応を確認し、旧接続でも通常の+1は送る', async () => {
    const { ctx, plan, posted, addToast, buf } = createBatchFixture(msg => {
      const layers = msg.reinforceFrom ? 3 : 1;
      buf.rawCells.set([1, 1, layers, 0, 1], 8 * CELL_BYTES);
      return { kind: 'ok', ap: 100 - layers, costAp: layers === 3 ? 2 : 1,
        boardVersion: 20 + layers, appliedOwner: 1, appliedLayers: layers };
    });
    const run = async () => {
      const pending = executeMultiSelectBatch(ctx, plan, { mode: 0, colorId: 0, approvedWarFactionIds: new Set() });
      await vi.runAllTimersAsync();
      await pending;
    };
    plan.executable.length = 1;
    Object.assign(plan.executable[0], { startLayers: 0, targetLayers: 3, costAp: 3, firstStepCostAp: 1 });
    Object.assign(plan, { targetLayers: 3, totalCostAp: 3 });
    const identity = { wsGen: 1, wsConnSeq: 1, userId: 1, logoutId: 's', bulkReinforce: true };
    ctx.wsSessionIdentityRef = { current: identity };
    ctx.boardSyncConnSeqRef = { current: 2 };
    await run(); // 再接続先の通知前。前接続の対応情報は無効
    ctx.wsSessionIdentityRef.current = { ...identity, wsConnSeq: 2, bulkReinforce: undefined };
    await run(); // 旧サーバー
    expect(posted).toEqual([]);
    expect(ctx.sentActionQueueRef.current).toHaveLength(0);
    expect(ctx.removeMultiSelectCells).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('再読み込み'), 'error');

    ctx.boardSyncConnSeqRef.current = 3;
    ctx.wsSessionIdentityRef.current = { ...identity, wsConnSeq: 3 };
    await run();
    const actions = () => posted.filter(m => m.type === 'sendAction');
    expect(actions().map(m => m.reinforceFrom)).toEqual([undefined, 1]);

    ctx.boardSyncConnSeqRef.current = 4;
    ctx.wsSessionIdentityRef.current = { ...identity, wsConnSeq: 4, bulkReinforce: undefined };
    buf.rawCells.set([1, 1, 1, 0, 1], 8 * CELL_BYTES);
    Object.assign(plan.executable[0], { kind: 'reinforce', startLayers: 1, targetLayers: 2, costAp: 1 });
    Object.assign(plan, { targetLayers: null, totalCostAp: 1 });
    await run();
    expect(actions()).toHaveLength(3);
    expect(actions()[2]).toMatchObject({ reinforceOnly: true, targetLayers: 2 });
    expect(actions()[2].reinforceFrom).toBeUndefined();
  });

  it('旧サーバーの形式非対応（不正なバイナリ形式）は初回拒否で後続送信を止め、安全条件を外した再送を行わず案内を出す', async () => {
    const { ctx, plan, posted, addToast } = createBatchFixture(() => ({
      kind: 'error', ap: 100, message: '不正なバイナリ形式',
    }));
    await executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 0,
      approvedWarFactionIds: new Set<number>(),
    });

    // 最初の1手だけ送信され、安全条件を外した再送も後続マスの送信も sendBatchEnd も行われない
    const actionMsgs = posted.filter((m) => m.type === 'sendAction');
    expect(actionMsgs).toHaveLength(1);
    expect(actionMsgs[0]).toMatchObject({ x: 2, y: 1, targetLayers: 1 });
    expect(posted.filter((m) => m.type === 'sendBatchEnd')).toHaveLength(0);
    // 単一マスの失敗カウント（失敗 1）にせず、ページ再読み込み・対応版確認の案内で停止する
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('対応していません'),
      'error'
    );
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('ページを再読み込み'),
      'error'
    );
    expect(addToast.mock.calls[0][0]).not.toContain('失敗 1');
  });

  it('送信中にユーザー切替で中断された場合、失効した操作を新しい選択世代に登録せず新ユーザーの選択を汚染しない', async () => {
    const buf = createBoardBuffers(6, 6);
    for (let i = 0; i < 36; i++) buf.rawCells[i * CELL_BYTES] = 1;
    buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 2] = 1;
    buf.rawCells[(1 * 6 + 1) * CELL_BYTES + 4] = 1;

    const unknownBatchCellsRef = {
      current: new Map<string, UnknownOutcomeBatchCell>(),
    };
    const selectionGenRef = { current: 7 };
    const wsGenRef = { current: 5 };
    const multiSelectActiveRef = { current: true };
    const removeMultiSelectCells = vi.fn(() => 0);

    const userA = {
      id: 1,
      username: 'alice',
      faction_id: 1,
      ap: 100,
      max_ap: 100,
      logout_id: 'logout-a',
      permissions: { can_recolor: true },
    } as unknown as MultiSelectControllerStateSnapshot['user'];
    const userB = {
      id: 2,
      username: 'bob',
      faction_id: 1,
      ap: 100,
      max_ap: 100,
      logout_id: 'logout-b',
      permissions: { can_recolor: true },
    } as unknown as MultiSelectControllerStateSnapshot['user'];

    const stateRef = {
      current: {
        boardWidth: 6,
        boardHeight: 6,
        user: userA,
        factions: [],
        diplomacy: { wars: [], truces: [], alliances: [], ceasefires: [] },
        myWarSet: new Set<number>(),
        season: {
          season_id: 1,
          phase: 'active' as const,
          game_rules: { max_layers: 10 },
        },
        actionMode: 'paint' as const,
        selectedColorId: 1,
        paintColorId: null,
      } as unknown as MultiSelectControllerStateSnapshot,
    };

    const batchWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const netWorker = {
      postMessage: vi.fn((msg: { type: string }) => {
        if (msg.type === 'sendAction') {
          // ユーザーAの送信待ち中にユーザーBへ切り替わり、新選択世代(8)と新wsGen(6)になった状態で切断中断される
          const waiters = Array.from(batchWaitersRef.current.values());
          batchWaitersRef.current.clear();
          wsGenRef.current = 6;
          selectionGenRef.current = 8;
          stateRef.current = { ...stateRef.current, user: userB };
          multiSelectActiveRef.current = true;
          for (const waiter of waiters) {
            waiter({ kind: 'disconnected', message: 'セッションが終了しました' });
          }
        }
      }),
    } as unknown as Worker;

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker },
      stateRef,
      wsConnectedRef: { current: true },
      wsGenRef,
      boardSyncedRef: { current: true },
      boardSyncConnSeqRef: { current: 1 },
      unmountedRef: { current: false },
      timelapseModeRef: { current: false },
      multiSelectActiveRef,
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCellsRef: { current: new Map([[1 * 6 + 2, { x: 2, y: 1, colorId: null }]]) },
      multiSelectSelectionGenRef: selectionGenRef,
      multiSelectCurrentCellRef: { current: null },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      sentActionQueueRef: { current: [] },
      batchActionWaitersRef: batchWaitersRef,
      unknownBatchCellsRef,
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
      requestOverlayRedraw: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        { x: 2, y: 1, key: 1 * 6 + 2, kind: 'claim', colorId: null, costAp: 1, targetFactionId: 0, needsWarConfirm: false, isEnclave: false, coreDistance: 1, coreDistanceAddedAp: 0, order: 0 },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 1,
      insufficientAp: false,
      targetLayers: null,
      counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    await executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set<number>(),
    });

    // 失効した旧ユーザーの操作は新しい選択世代へ登録されず、新ユーザーの選択解除も呼ばれない
    expect(unknownBatchCellsRef.current.size).toBe(0);
    expect(removeMultiSelectCells).not.toHaveBeenCalled();
  });

  it('同盟国帰属予定のマスが送信前に自国領1層へ先取りされていたら送信せず選択を保持して停止する', async () => {
    const bw = 6;
    const bh = 4;
    const rawCells = new Uint8Array(bw * bh * CELL_BYTES);
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        rawCells[(y * bw + x) * CELL_BYTES] = 1;
      }
    }
    // (1,1) 自国領、(2,1) も送信前に味方が自国領1層で先取り済み
    for (const x of [1, 2]) {
      const off = (1 * bw + x) * CELL_BYTES;
      rawCells[off + 2] = 1;
      rawCells[off + 4] = 1;
      rawCells[off + 5] = 0;
    }
    const postMessage = vi.fn();
    const removeMultiSelectCells = vi.fn(() => 1);
    const addToast = vi.fn();
    const ctx: MultiSelectBatchRunnerContext = {
      stateRef: {
        current: {
          boardWidth: bw,
          boardHeight: bh,
          user: {
            id: 1,
            username: 'alice',
            logout_id: 's1',
            faction_id: 1,
            ap: 100,
            max_ap: 100,
            permissions: { can_recolor: true },
          },
          factions: [{ id: 1, color_id: 1, territory_count: 2 }],
          season: {
            season_id: 1,
            phase: 'active' as const,
            cost_config: {
              claim_cost: 1,
              reinforce_cost: 1,
              enemy_normal_multiplier: 2,
              enemy_core_multiplier: 4,
              core_distance_rate: 0,
            },
            game_rules: { max_layers: 10 },
          },
          myWarSet: new Set<number>([2]),
          diplomacy: { wars: [], truces: [], alliances: [], ceasefires: [] },
          actionMode: 'paint' as const,
          selectedColorId: 1,
          paintColorId: null,
        },
      } as unknown as MultiSelectBatchRunnerContext['stateRef'],
      buffersRef: {
        current: {
          sabEnabled: false,
          ctrl: undefined,
          boardWidth: bw,
          boardHeight: bh,
          rawCells,
        },
      } as unknown as MultiSelectBatchRunnerContext['buffersRef'],
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      glContextStatusRef: { current: 'ok' },
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      wsGenRef: { current: 1 },
      wsConnIdRef: { current: 1 },
      boardSyncConnSeqRef: { current: 1 },
      unmountedRef: { current: false },
      timelapseModeRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCellsRef: { current: new Map([[1 * bw + 2, { x: 2, y: 1, colorId: null }]]) },
      multiSelectSelectionGenRef: { current: 1 },
      multiSelectCurrentCellRef: { current: null },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      sentActionQueueRef: { current: [] },
      batchActionWaitersRef: { current: new Map() },
      unknownBatchCellsRef: { current: new Map() },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast,
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
      requestOverlayRedraw: vi.fn(),
    };
    const plan: MultiSelectPlan = {
      executable: [
        {
          x: 2,
          y: 1,
          key: 1 * bw + 2,
          kind: 'capture',
          colorId: null,
          costAp: 2,
          targetFactionId: 2,
          supportOwner: 3,
          needsWarConfirm: false,
          isEnclave: false,
          coreDistance: 0,
          coreDistanceAddedAp: 0,
          order: 0,
        },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: 2,
      insufficientAp: false,
      targetLayers: 3,
      counts: { claim: 0, reinforce: 0, capture: 1, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    await executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set<number>(),
    });

    expect(postMessage).not.toHaveBeenCalled();
    expect(removeMultiSelectCells).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(
      expect.stringContaining('領有者が変わりました。再見積もりしてください'),
      'error'
    );
  });

  it.each([
    { start: 2, target: 3, appliedLayers: 2, expectRemoved: false, label: '確定直前に1層へ落ち補強後2層' },
    { start: 2, target: 3, appliedLayers: 3, expectRemoved: true, label: '対照：補強後3層で目標到達' },
    { start: 1, target: 100, appliedLayers: 100, expectRemoved: true, label: '1→100の一括強化' },
    { start: 1, live: 99, target: 100, appliedLayers: 100, expectRemoved: true, label: '味方が99層まで強化' },
    { start: 1, live: 99, target: 100, appliedLayers: 1, expectRemoved: false, lost: true, label: '送信後に奪取・奪還' },
    { start: 99, target: 100, appliedLayers: 100, expectRemoved: true, label: '当初から残り1層' },
  ])('タイムアウトなし・目標層の補強（$label）', async ({ start, target, appliedLayers, expectRemoved, live = start, lost = false }) => {
    const cost = target - start;
    const charge = target - live;
    const buf = createBoardBuffers(6, 6);
    const cellIdx = 1 * 6 + 2;
    buf.rawCells[cellIdx * CELL_BYTES + 0] = 1; // 陸地
    buf.rawCells[cellIdx * CELL_BYTES + 2] = start;
    buf.rawCells[cellIdx * CELL_BYTES + 4] = 1; // 自勢力1

    const batchWaitersRef = { current: new Map<number, (o: BatchActionOutcome) => void>() };
    const removeMultiSelectCells = vi.fn();
    const unknownBatchCellsRef = { current: new Map() };
    const netWorker = {
      postMessage: vi.fn((msg: { type?: string; actionId?: number }) => {
        if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
          const waiter = batchWaitersRef.current.get(msg.actionId);
          if (waiter) {
            batchWaitersRef.current.delete(msg.actionId);
            if (lost) {
              buf.rawCells[cellIdx * CELL_BYTES + 4] = 2;
              buf.rawCells[cellIdx * CELL_BYTES + 2] = 1;
              buf.rawCells[cellIdx * CELL_BYTES + 4] = 1;
              waiter({ kind: 'error', ap: 100, message: '層数が減りました。再見積もりしてください' });
              return;
            }
            // 確定直前に層数が変化した結果を通常の成功応答として返す
            waiter({
              kind: 'ok',
              ap: 100 - charge,
              costAp: charge,
              boardVersion: 20,
              appliedOwner: 1,
              appliedLayers,
            });
          }
        }
      }),
    } as unknown as Worker;

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker },
      stateRef: {
        current: {
          boardWidth: 6,
          boardHeight: 6,
          user: { id: 10, logout_id: 's', username: 'u', role: 'user', faction_id: 1, ap: 100, last_ap_refill: '' } as never,
          factions: [{ id: 1, name: 'F1', color_id: 1, leader_user_id: 10, territory_count: 1, core_count: 0, member_count: 1 }] as never,
          diplomacy: { wars: [], truces: [], alliances: [], pact_requests: [] } as never,
          myWarSet: new Set<number>(),
          season: {
            phase: 'active',
            season_id: 1,
            tick_number: 1,
            next_tick_unix: 0,
            cost_config: DEFAULT_COST_CONFIG,
            game_rules: { max_layers: 100 } as never,
          } as never,
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
        },
      },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef: { current: 1 },
      boardSyncConnSeqRef: { current: 1 },
      wsSessionIdentityRef: { current: { wsGen: 1, wsConnSeq: 1, userId: 10, logoutId: 's', bulkReinforce: true } },
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: { current: new Map([[cellIdx, { x: 2, y: 1 }]]) },
      multiSelectSelectionGenRef: { current: 10 },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      sentActionQueueRef: { current: [] },
      batchActionWaitersRef: batchWaitersRef,
      unknownBatchCellsRef,
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
      requestOverlayRedraw: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        {
          x: 2,
          y: 1,
          key: cellIdx,
          kind: 'reinforce',
          startLayers: start,
          colorId: null,
          costAp: cost,
          targetFactionId: 1,
          needsWarConfirm: false,
          isEnclave: false,
          coreDistance: 0,
          coreDistanceAddedAp: 0,
          order: 0,
        },
      ],
      skipped: [],
      alreadySatisfied: [],
      warTargets: [],
      totalCostAp: cost,
      insufficientAp: false,
      targetLayers: target,
      counts: { claim: 0, reinforce: 1, capture: 0, recolor: 0 },
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    // 見積もり確定後、送信前に味方が補強する。奪取・奪還はpostMessage受信後だけ許可。
    buf.rawCells[cellIdx * CELL_BYTES + 2] = live;
    const runPromise = executeMultiSelectBatch(ctx, plan, {
      mode: 0,
      colorId: 1,
      approvedWarFactionIds: new Set<number>(),
    });
    await vi.runAllTimersAsync();
    await runPromise;

    const sendCalls = (netWorker.postMessage as ReturnType<typeof vi.fn>).mock.calls.filter(
      (c) => (c[0] as { type?: string })?.type === 'sendAction'
    );
    expect(sendCalls).toHaveLength(1);
    expect(sendCalls[0][0]).toMatchObject({ targetLayers: target, warMaxCostAp: charge, reinforceOnly: true });
    expect(sendCalls[0][0].reinforceFrom).toBe(cost > 1 ? live : undefined);
    if (lost) {
      expect(ctx.addToast).toHaveBeenCalledWith(expect.stringContaining('再見積もり'), 'info');
      expect(ctx.scheduleMultiSelectPlan).toHaveBeenCalled();
    }
    if (expectRemoved) {
      expect(removeMultiSelectCells).toHaveBeenCalledWith([{ x: 2, y: 1 }]);
    } else {
      expect(removeMultiSelectCells).not.toHaveBeenCalled();
    }
  });

  it('一括開発(mode=2)終了時の alreadySatisfied 整理は塗り層ではなく開発度・中核・所属で確認する', async () => {
    const bw = 4;
    const bh = 2;
    const buf = createBoardBuffers(bw, bh);
    const devCells = new Uint8Array(bw * bh);
    buf.devCells = devCells;
    buf.devCellsBuffer = devCells.buffer;
    const idxA = 1; // (1,0): 塗り層1, 開発度3, 中核 (既達)
    const idxB = 2; // (2,0): 塗り層1, 開発度2->3, 中核 (実行)
    const idxC = 3; // (3,0): 塗り層1, 開発度3, 非中核 (中核喪失 -> 達成扱いしない)
    for (const idx of [idxA, idxB, idxC]) {
      const off = idx * CELL_BYTES;
      buf.rawCells[off] = 1;
      buf.rawCells[off + 2] = 1; // layers = 1 (< target 3)
      buf.rawCells[off + 3] = idx === idxC ? 0 : 1; // isCore
      buf.rawCells[off + 4] = 1; // factionId = 1
    }
    devCells[idxA] = 3;
    devCells[idxB] = 2;
    devCells[idxC] = 3;

    const removeMultiSelectCells = vi.fn();
    const batchWaitersRef = { current: new Map<number, (res: never) => void>() };
    const netWorker = {
      postMessage: vi.fn((msg: { type?: string; actionId?: number }) => {
        if (msg.type === 'sendAction' && typeof msg.actionId === 'number') {
          devCells[idxB] = 3;
          queueMicrotask(() => {
            batchWaitersRef.current.get(msg.actionId!)?.({
              kind: 'ok',
              ap: 50,
              costAp: 20,
              boardVersion: 20,
              appliedOwner: 1,
              appliedLayers: 3,
            } as never);
          });
        }
      }),
    } as unknown as Worker;

    const ctx: MultiSelectBatchRunnerContext = {
      buffersRef: { current: buf },
      netWorkerRef: { current: netWorker },
      stateRef: {
        current: {
          boardWidth: bw,
          boardHeight: bh,
          user: { id: 10, logout_id: 's', username: 'u', role: 'user', faction_id: 1, ap: 100, last_ap_refill: '' } as never,
          factions: [{ id: 1, name: 'F1', color_id: 1, leader_user_id: 10, territory_count: 3, core_count: 2, member_count: 1 }] as never,
          diplomacy: { wars: [], truces: [], alliances: [], pact_requests: [] } as never,
          myWarSet: new Set<number>(),
          season: {
            phase: 'active',
            season_id: 1,
            tick_number: 1,
            next_tick_unix: 0,
            cost_config: DEFAULT_COST_CONFIG,
            game_rules: { max_layers: 10, max_development: 5 } as never,
          } as never,
          actionMode: 2,
          selectedColorId: 1,
          paintColorId: null,
        },
      },
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef: { current: 1 },
      timelapseModeRef: { current: false },
      unmountedRef: { current: false },
      multiSelectActiveRef: { current: true },
      multiSelectRunningRef: { current: false },
      multiSelectCancelRef: { current: false },
      multiSelectCancelWakeRef: { current: null },
      multiSelectCurrentCellRef: { current: null },
      multiSelectCellsRef: {
        current: new Map([
          [idxA, { x: 1, y: 0 }],
          [idxB, { x: 2, y: 0 }],
          [idxC, { x: 3, y: 0 }],
        ]),
      },
      multiSelectSelectionGenRef: { current: 1 },
      nextActionIdRef: { current: 0 },
      nextBatchIdRef: { current: 0 },
      sentActionQueueRef: { current: [] },
      batchActionWaitersRef: batchWaitersRef as never,
      unknownBatchCellsRef: { current: new Map() },
      setMultiSelectRunning: vi.fn(),
      setMultiSelectProgress: vi.fn(),
      setPendingBatchWar: vi.fn(),
      addToast: vi.fn(),
      refreshFactionsNow: vi.fn(),
      removeMultiSelectCells,
      scheduleMultiSelectPlan: vi.fn(),
      requestOverlayRedraw: vi.fn(),
    };

    const plan: MultiSelectPlan = {
      executable: [
        {
          x: 2,
          y: 0,
          key: idxB,
          kind: 'develop',
          startLayers: 2,
          colorId: null,
          costAp: 20,
          targetFactionId: 1,
          needsWarConfirm: false,
          isEnclave: false,
          coreDistance: 0,
          coreDistanceAddedAp: 0,
          order: 1,
        },
      ],
      skipped: [],
      alreadySatisfied: [
        { x: 1, y: 0, key: idxA, layers: 3 },
        { x: 3, y: 0, key: idxC, layers: 3 },
      ],
      warTargets: [],
      totalCostAp: 20,
      insufficientAp: false,
      targetLayers: 3,
      counts: { claim: 0, reinforce: 0, capture: 0, recolor: 0, develop: 1 } as never,
      enclaveCount: 0,
      coreDistancePenaltyCount: 0,
      reorderedForAdjacency: false,
    };

    const source = { snapshotGen: 2, wsGen: 1, wsConnSeq: 2, bufferGen: 1 };
    beginMapDevelopment(buf.devCells!, source);
    Object.assign(ctx, { boardSyncConnSeqRef: { current: 2 } });
    await executeMultiSelectBatch(ctx, plan, {
      mode: 2, colorId: 0, approvedWarFactionIds: new Set<number>(),
    });
    expect(removeMultiSelectCells).not.toHaveBeenCalled();
    expect(ctx.sentActionQueueRef.current).toHaveLength(0);
    noteMapDevelopment(buf.devCells!, source, true);
    await executeMultiSelectBatch(ctx, plan, {
      mode: 2,
      colorId: 0,
      approvedWarFactionIds: new Set<number>(),
    });

    expect(ctx.sentActionQueueRef.current.at(-1)).toMatchObject({ batchTargetLayer: 3, batchMaxLayers: 5 });
    const removedCoords = removeMultiSelectCells.mock.calls
      .flatMap((c) => c[0] as Array<{ x: number; y: number }>)
      .map((p) => `${p.x},${p.y}`);
    expect(removedCoords).toContain('1,0'); // A: 開発度3・中核 -> 解除
    expect(removedCoords).toContain('2,0'); // B: 開発成功 -> 解除
    expect(removedCoords).not.toContain('3,0'); // C: 中核喪失 -> 達成扱いしない
  });
});

it('取得1＋重ね塗り2の承認後に単価が10へ上がったら取得も送信しない', async () => {
  const postMessage = vi.fn();
  const scheduleMultiSelectPlan = vi.fn();
  const ctx = {
    multiSelectRunningRef: { current: false }, wsConnectedRef: { current: true },
    netWorkerRef: { current: { postMessage } }, addToast: vi.fn(), scheduleMultiSelectPlan,
    stateRef: { current: {
      user: { faction_id: 1, ap: 100 },
      season: { phase: 'active', cost_config: { ...DEFAULT_COST_CONFIG, reinforce_cost: 10 } },
    } },
  } as unknown as Parameters<typeof executeMultiSelectBatch>[0];
  const plan = {
    executable: [{ x: 0, y: 0, key: 0, kind: 'claim', costAp: 3, firstStepCostAp: 1,
      startLayers: 0, targetLayers: 3, actionCount: 3 }],
    targetLayers: 3, totalCostAp: 3, skipped: [],
  } as unknown as MultiSelectPlan;
  await executeMultiSelectBatch(ctx, plan, { mode: 0, colorId: 1, approvedWarFactionIds: new Set() });
  expect(postMessage).not.toHaveBeenCalled();
  expect(scheduleMultiSelectPlan).toHaveBeenCalledOnce();
});

import { createEncirclementSyncController } from './encirclementSync';
import { describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  STATUS_ERROR,
  STATUS_OK,
} from '../../../shared/protocol';
import type { UnknownOutcomeBatchCell } from '../../multiSelect/types';
import {
  createNetWorkerMessageHandler,
  createServerEventDispatcher,
} from './netWorkerHandler';
import { tint } from '../../mapEffects';
import { makeDeps } from './netWorkerHandler.testHelpers';

describe('netWorkerHandler (ap & batch recovery)', () => {
  it('Tickをまたいで遅延到着した塗り応答で補充後のAP表示を旧値へ戻さず再取得しつつキューと結果を維持する (Issue 7)', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const onActionApplied = vi.fn();
    const batchWaiter = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      onActionApplied,
      receivedInitialTickSyncWsGenRef: { current: 3 },
      knownSeasonIdRef: { current: 1 },
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: true },
      userInitializedRef: { current: true },
      inFlightRefreshRef: { current: null },
      lastRefreshAtRef: { current: 0 },
      updateSeasonState: vi.fn(),
      hydrateNotificationsIfReady: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      scheduleJitteredMetadataRefresh: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
    });
    deps.params.stateRef.current.user = {
      id: 1,
      username: 'alice',
      ap: 10,
      max_ap: 100,
      faction_id: 1,
    } as unknown as NonNullable<typeof deps.params.stateRef.current.user>;

    // 1. Tick 前に塗りを送信（キューに積まれる）
    deps.params.batchActionWaitersRef.current.set(901, batchWaiter);
    deps.params.sentActionQueueRef.current.push({
      id: 501,
      x: 4,
      y: 5,
      mode: 0,
      colorId: 2,
      costAp: 1,
      costKnown: true,
      batchActionId: 901,
      wasBatch: true,
    });

    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 2. Tick 同期を受信し、プロフィール反映により AP が 19 へ更新された状態になる
    handler({
      data: {
        type: 'tickSync',
        wsGen: 3,
        phase: 'active',
        tickNumber: 11,
        ap: 0xffff,
        nextTickUnix: 1700000300,
        seasonId: 1,
      },
    } as MessageEvent);
    deps.params.stateRef.current.user = {
      ...deps.params.stateRef.current.user!,
      ap: 19,
    };

    // 3. Tick 前に確定していた塗りの遅延応答 (ap=9) が到着
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 9,
        costAp: 1,
      },
    } as MessageEvent);

    // 旧 AP (9) での上書きは行わず、AP 再同期を予約しつつ操作結果・送信キュー・batchWaiter は維持する
    expect(syncUserAp).not.toHaveBeenCalledWith(9);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(onActionApplied).toHaveBeenCalledTimes(1);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(batchWaiter).toHaveBeenCalledWith({ kind: 'ok', ap: 19, costAp: 1 });

    // 4. Tick 後に新規送信した塗りの応答は従来どおり即座に syncUserAp を反映する
    deps.params.sentActionQueueRef.current.push({
      id: 502,
      x: 5,
      y: 5,
      mode: 0,
      colorId: 2,
      costAp: 1,
      costKnown: true,
    });
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 18,
        costAp: 1,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(18);
  });

  it('個別AP付与通知が先着し最新/me反映後に古い塗り応答が後着しても旧APへ戻さない', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const scheduleJitteredMetadataRefresh = vi.fn();
    const onActionApplied = vi.fn();
    const batchWaiter = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      scheduleJitteredMetadataRefresh,
      onActionApplied,
      apVersionRef: { current: 1 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      userInitializedRef: { current: true },
      pendingUserEventsRef: { current: [] },
      unmountedRef: { current: false },
      requestOverlayRedrawRef: { current: vi.fn() },
      addToast: vi.fn(),
    });
    deps.params.stateRef.current.user!.ap = 10;
    deps.params.sentActionQueueRef.current = [
      {
        id: 601,
        x: 3,
        y: 4,
        mode: 0,
        colorId: 2,
        costAp: 1,
        costKnown: true,
        batchActionId: 601,
        wasBatch: true,
      },
    ];
    deps.params.batchActionWaitersRef.current.set(601, batchWaiter);
    const dispatchServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, dispatchServerEvent);

    // 1. 塗り応答より先に個別 AP 付与通知が到着する（通知内の AP 値は無条件適用しない）
    const prevApVer = deps.params.apVersionRef.current;
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_granted', ap: 100, mode: 'set' },
      },
    } as MessageEvent);
    expect(deps.params.stateRef.current.user?.ap).toBe(10);
    expect(deps.params.apVersionRef.current).toBe(prevApVer + 1);
    expect(deps.params.sentActionQueueRef.current[0].needsApRefresh).toBe(true);
    expect(scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);

    // 2. 最新 /me の取得が完了し残高が 100 AP に更新された後、古い塗り応答 (ap: 9) が後着する
    deps.params.stateRef.current.user!.ap = 100;
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 9,
        costAp: 1,
      },
    } as MessageEvent);

    // FIFO・操作結果・batchWaiter を処理しつつ、旧 AP (9) へ戻さず最新 /me の再取得を予約する
    expect(syncUserAp).not.toHaveBeenCalledWith(9);
    expect(deps.params.stateRef.current.user?.ap).toBe(100);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(onActionApplied).toHaveBeenCalledTimes(1);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(batchWaiter).toHaveBeenCalledWith({ kind: 'ok', ap: 100, costAp: 1 });

    // 3. 付与通知後に新規送信した塗りの応答は従来どおり即座に syncUserAp を反映する
    deps.params.sentActionQueueRef.current.push({
      id: 602,
      x: 4,
      y: 4,
      mode: 0,
      colorId: 2,
      costAp: 1,
      costKnown: true,
    });
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 99,
        costAp: 1,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(99);
  });

  it('別タブの通常塗り後の ap_synced で残高と一括見積もりを即時更新し、古い版や未応答操作との逆転を防ぐ', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const schedulePlan = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      scheduleMultiSelectPlanRef: { current: schedulePlan },
      apVersionRef: { current: 1 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      userInitializedRef: { current: true },
      pendingUserEventsRef: { current: [] },
      unmountedRef: { current: false },
      requestOverlayRedrawRef: { current: vi.fn() },
      addToast: vi.fn(),
    });
    const dispatchServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, dispatchServerEvent);

    deps.params.userInitializedRef.current = false;
    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3, wsConnSeq: 1 } } as MessageEvent);
    handler({ data: { type: 'serverEvent', wsGen: 3, wsConnSeq: 1,
      event: { type: 'ap_synced', ap: 99, ap_version: 100 } } } as MessageEvent);
    expect(deps.params.pendingUserEventsRef.current).toMatchObject([{ wsConnSeq: 1 }]);
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3, wsConnSeq: 1 } } as MessageEvent);
    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3, wsConnSeq: 2 } } as MessageEvent);
    expect(deps.params.pendingUserEventsRef.current).toHaveLength(0);
    expect(scheduleUserRefresh).toHaveBeenCalled();
    deps.params.userInitializedRef.current = true;
    scheduleUserRefresh.mockClear();

    // 1. 自タブに未応答操作がなければ ap_synced で即座に残高と一括見積もりを更新する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 49, ap_version: 2 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledTimes(1);
    expect(syncUserAp).toHaveBeenCalledWith(49);
    expect(schedulePlan).toHaveBeenCalledTimes(1);

    // 2. 古い版の ap_synced は無視する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 50, ap_version: 1 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledTimes(1);

    // 3. 自タブに未応答操作がある場合は直接上書きせず再照合印を付け、後着の旧応答による逆転を防ぐ
    deps.params.sentActionQueueRef.current = [
      { id: 701, x: 1, y: 1, mode: 0, colorId: 2, costAp: 1, costKnown: true },
    ];
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 48, ap_version: 3 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledTimes(1);
    expect(deps.params.sentActionQueueRef.current[0].needsApRefresh).toBe(true);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('ap_granted で版が進んだ後は古い ap_synced を無視し、ap_synced 更新時は apVersionRef を進める', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const scheduleMultiSelectPlan = vi.fn();
    const apVersionRef = { current: 1 };
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      scheduleJitteredMetadataRefresh: vi.fn(),
      scheduleMultiSelectPlanRef: { current: scheduleMultiSelectPlan },
      apVersionRef,
      seasonStatusGenRef: { current: 0 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      userInitializedRef: { current: true },
      pendingUserEventsRef: { current: [] },
      unmountedRef: { current: false },
      requestOverlayRedrawRef: { current: vi.fn() },
      addToast: vi.fn(),
    });
    const dispatchServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, dispatchServerEvent);
    const verBefore = apVersionRef.current;

    // 1. 管理者変更等の ap_granted (ap_version: 5) を受信
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_granted', ap: 80, ap_version: 5, mode: 'set' },
      },
    } as MessageEvent);
    expect(apVersionRef.current).toBeGreaterThan(verBefore);

    // 2. 古い版の ap_synced (ap_version: 4) は無視し、AP表示も一括見積もりも巻き戻さない
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 30, ap_version: 4 },
      },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();
    expect(scheduleMultiSelectPlan).not.toHaveBeenCalled();

    // 3. 新しい版の ap_synced (ap_version: 6) は反映し、/me 取得中の上書き防止のため apVersionRef も進める
    const verBeforeSync = apVersionRef.current;
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 79, ap_version: 6 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(79);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);
    expect(apVersionRef.current).toBeGreaterThan(verBeforeSync);

    // 4. 版なしの ap_synced は古い値で上書きせず /me で再照合する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_synced', ap: 10 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledTimes(1);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('初回接続・再接続の ws_session_ready 後も hourly_tick の ap_version を消さず、古い ap_synced を拒否し再起動後の低い版は受理する', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const scheduleMultiSelectPlan = vi.fn();
    const apVersionRef = { current: 1 };
    const wsConnIdRef = { current: null as number | null };
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      scheduleJitteredMetadataRefresh: vi.fn(),
      scheduleMultiSelectPlanRef: { current: scheduleMultiSelectPlan },
      apVersionRef,
      wsConnIdRef,
      seasonStatusGenRef: { current: 0 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      userInitializedRef: { current: true },
      pendingUserEventsRef: { current: [] },
      unmountedRef: { current: false },
      requestOverlayRedrawRef: { current: vi.fn() },
      setUser: vi.fn(),
      setFactionRefreshSeq: vi.fn(),
      addToast: vi.fn(),
      pushNotification: vi.fn(),
    });
    const dispatchServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, dispatchServerEvent);
    deps.params.stateRef.current = {
      ...deps.params.stateRef.current,
      diplomacy: { truces: [] } as unknown as typeof deps.params.stateRef.current.diplomacy,
      factions: [],
    };

    // 1. 初回物理接続 -> ws_session_ready(conn_id: 101) -> hourly_tick(ap_version: 5)
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 3, wsConnSeq: 1 },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 1,
        event: { type: 'ws_session_ready', conn_id: 101, user_id: 1, logout_id: 'l1' },
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 1,
        event: {
          type: 'hourly_tick',
          tick_number: 10,
          ap_refilled: true,
          ap_version: 5,
        },
      },
    } as MessageEvent);
    expect(apVersionRef.current).toBe(1);

    // 2. /me 完了前後に古い ap_synced(4, 5) が届いても、ws_session_ready で版が消えていないため拒否される
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 1,
        event: { type: 'ap_synced', ap: 10, ap_version: 4 },
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 1,
        event: { type: 'ap_synced', ap: 12, ap_version: 5 },
      },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();
    expect(scheduleMultiSelectPlan).not.toHaveBeenCalled();

    // 3. Tick 後の新しい塗りの ap_synced(ap_version: 6) は反映する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 1,
        event: { type: 'ap_synced', ap: 24, ap_version: 6 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(24);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);
    expect(apVersionRef.current).toBe(2);

    // 4. サーバー再起動後の再接続 (wsConnSeq: 2, conn_id: 202):
    //    物理接続開始時に版がリセットされ、低い版の hourly_tick(ap_version: 2) を受理・保持する
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 3, wsConnSeq: 2 },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 2,
        event: { type: 'ws_session_ready', conn_id: 202, user_id: 1, logout_id: 'l1' },
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 2,
        event: {
          type: 'hourly_tick',
          tick_number: 11,
          ap_refilled: true,
          ap_version: 2,
        },
      },
    } as MessageEvent);
    // 再接続後の古い ap_synced(1) は拒否し、新しい ap_synced(3) は反映する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 2,
        event: { type: 'ap_synced', ap: 5, ap_version: 1 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledTimes(1);

    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 2,
        event: { type: 'ap_synced', ap: 30, ap_version: 3 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(30);
    expect(syncUserAp).toHaveBeenCalledTimes(2);

    // 5. さらにサーバー再起動後の新接続 (wsConnSeq: 3) では低い版 ap_synced(1) も受理できる
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 3, wsConnSeq: 3 },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 3,
        event: { type: 'ws_session_ready', conn_id: 303, user_id: 1, logout_id: 'l1' },
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        wsConnSeq: 3,
        event: { type: 'ap_synced', ap: 40, ap_version: 1 },
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(40);
    expect(syncUserAp).toHaveBeenCalledTimes(3);
  });

  it.each([[402, 3], [401, 2]])('遅延応答は操作IDと接続世代の両方を照合する (%i, %i)', (actionId, wsGen) => {
    const entry = { actionId, wsGen, x: 2, y: 3, selectionGen: 9 };
    const pending = new Map([['2,3', entry]]);
    const restore = vi.fn(() => 1);
    const { deps, syncUserAp } = makeDeps({
      unknownBatchCellsRef: { current: pending },
      multiSelectSelectionGenRef: { current: 9 },
      restoreMultiSelectCellsRef: { current: restore },
      sentActionQueueRef: { current: [
        { id: 401, x: 2, y: 3, mode: 0, colorId: 0, costAp: 1, costKnown: true, wasBatch: true, timedOut: true },
      ] },
    });
    createNetWorkerMessageHandler(deps, vi.fn())({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_ERROR, ap: 50 },
    } as MessageEvent);
    expect(pending.get('2,3')).toBe(entry);
    expect(restore).not.toHaveBeenCalled();
    expect(syncUserAp).not.toHaveBeenCalled();
  });

  it('書込中は未確定のままにし、安定後は未適用と次層だけを復元して成功済み操作を除外する', () => {
    vi.useFakeTimers();
    try {
      const pending = new Map([0, 1, 2, 3].map(x => [`${x},0`, {
        actionId: 401 + x, wsGen: 3, x, y: 0, selectionGen: 9,
        expectedNextLayer: 2, targetLayer: 3, maxLayers: 10,
      }]));
      const restore = vi.fn(() => 1);
      const { deps, buffers } = makeDeps({
        unknownBatchCellsRef: { current: pending },
        multiSelectSelectionGenRef: { current: 9 },
        restoreMultiSelectCellsRef: { current: restore },
        sentActionQueueRef: { current: [
          { id: 404, x: 3, y: 0, mode: 0, colorId: 0, costAp: 1, costKnown: true, wasBatch: true, timedOut: true },
        ] },
      });
      Object.assign(deps.params, {
        labelFailRetryCountRef: { current: 0 }, boardLabelVersionRef: { current: 0 },
        labelRecomputeInFlightRef: { current: false }, labelGenRef: { current: 0 },
        setBoardLoaded: vi.fn(), refreshActiveInspectRef: { current: vi.fn() },
      });
      Object.assign(deps, {
        clearScheduledLabelRecompute: vi.fn(), clearLabelFailRetry: vi.fn(),
        labelsStaleRef: { current: false }, inFlightLabelBoardVersionRef: { current: 0 },
        initialUrlFocusedRef: { current: true },
      });
      deps.renderer.uploadFullBoard = vi.fn();
      buffers.sabEnabled = true;
      buffers.ctrl = new Int32Array(4);
      buffers.ctrl[0] = 1;
      const handler = createNetWorkerMessageHandler(deps, vi.fn());
      const snapshot = () => handler({ data: {
        type: 'snapshotReady', boardWidth: 4, boardHeight: 4, bufferGen: 1,
      } } as MessageEvent);
      snapshot();
      handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 49 } } as MessageEvent);
      expect(pending.size).toBe(4);
      expect(restore).not.toHaveBeenCalled();
      for (const x of [1, 2]) {
        buffers.rawCells[x * CELL_BYTES + 4] = 1;
        buffers.rawCells[x * CELL_BYTES + 2] = x + 1;
      }
      buffers.ctrl[0] = 2;
      vi.advanceTimersByTime(40);
      expect(restore).toHaveBeenCalledWith([{ x: 0, y: 0 }, { x: 1, y: 0 }]);
      expect([...pending.keys()]).toEqual(['3,0']);
      buffers.rawCells[3 * CELL_BYTES + 4] = 1;
      buffers.rawCells[3 * CELL_BYTES + 2] = 3;
      snapshot();
      expect(pending.size).toBe(0);
      expect(restore).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('目標3層の途中で遅延成功後に相手が奪還したマスは、成功後に取得開始した全盤面で保留解除される', () => {
    vi.useFakeTimers();
    try {
      const pending = new Map<string, UnknownOutcomeBatchCell>([
        ['1,0', {
          actionId: 501, wsGen: 3, x: 1, y: 0, colorId: 2, selectionGen: 9,
          expectedNextLayer: 2, targetLayer: 3, maxLayers: 10,
        }],
        ['2,0', {
          actionId: 502, wsGen: 3, x: 2, y: 0, colorId: 2, selectionGen: 8,
          expectedNextLayer: 2, targetLayer: 3, maxLayers: 10,
        }],
      ]);
      const restore = vi.fn(() => 1);
      const schedulePlan = vi.fn();
      const selectionGenRef = { current: 9 };
      const { deps, buffers } = makeDeps({
        unknownBatchCellsRef: { current: pending },
        multiSelectSelectionGenRef: selectionGenRef,
        restoreMultiSelectCellsRef: { current: restore },
        scheduleMultiSelectPlanRef: { current: schedulePlan },
        sentActionQueueRef: {
          current: [
            { id: 501, x: 1, y: 0, mode: 0, colorId: 2, costAp: 1, costKnown: true, wasBatch: true, timedOut: true },
            { id: 502, x: 2, y: 0, mode: 0, colorId: 2, costAp: 1, costKnown: true, wasBatch: true, timedOut: true },
          ],
        },
      });
      Object.assign(deps.params, {
        labelFailRetryCountRef: { current: 0 }, boardLabelVersionRef: { current: 0 },
        labelRecomputeInFlightRef: { current: false }, labelGenRef: { current: 0 },
        setBoardLoaded: vi.fn(), refreshActiveInspectRef: { current: vi.fn() },
      });
      Object.assign(deps, {
        clearScheduledLabelRecompute: vi.fn(), clearLabelFailRetry: vi.fn(),
        labelsStaleRef: { current: false }, inFlightLabelBoardVersionRef: { current: 0 },
        initialUrlFocusedRef: { current: true },
      });
      deps.renderer.uploadFullBoard = vi.fn();
      buffers.sabEnabled = true;
      buffers.ctrl = new Int32Array(4);
      buffers.ctrl[0] = 2;
      // 相手勢力(2)が奪還して1層所有している状態
      for (const x of [1, 2]) {
        buffers.rawCells[x * CELL_BYTES + 4] = 2;
        buffers.rawCells[x * CELL_BYTES + 2] = 1;
      }

      const handler = createNetWorkerMessageHandler(deps, vi.fn());
      // 成功応答時点では snapshotGen=1 の取得が既に開始済み
      handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 49, snapshotGen: 1 } } as MessageEvent);
      handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 48, snapshotGen: 1 } } as MessageEvent);
      expect(pending.get('1,0')?.recheck).toBe('success');
      expect(pending.get('2,0')?.recheck).toBe('success');

      // 成功前に開始した全盤面(snapshotGen=1)では早期解除しない
      handler({ data: { type: 'snapshotReady', boardWidth: 4, boardHeight: 4, bufferGen: 1, snapshotGen: 1 } } as MessageEvent);
      expect(pending.size).toBe(2);
      expect(restore).not.toHaveBeenCalled();

      // 成功後に取得開始した新しい全盤面(snapshotGen=2)でも、共有盤面が書込中(奇数)の間は早期解除しない
      buffers.ctrl[0] = 3;
      handler({ data: { type: 'snapshotReady', boardWidth: 4, boardHeight: 4, bufferGen: 1, snapshotGen: 2 } } as MessageEvent);
      expect(pending.size).toBe(2);
      expect(restore).not.toHaveBeenCalled();

      // 書込完了後にリトライで保留が解除される。同一選択世代(9)の1,0は再見積もり用に復元し、旧選択世代(8)の2,0は勝手に戻さない
      buffers.ctrl[0] = 4;
      schedulePlan.mockClear();
      vi.advanceTimersByTime(40);
      expect(pending.size).toBe(0);
      expect(restore).toHaveBeenCalledTimes(1);
      expect(restore).toHaveBeenCalledWith([{ x: 1, y: 0, colorId: 2 }]);
      expect(schedulePlan).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it('結果未確定のタイムアウト一括塗りマスは失敗応答で復元し、成功応答では復元しない', () => {
    const restoreCells = vi.fn(() => 1);
    const removeCells = vi.fn(() => 1);
    const schedulePlan = vi.fn();
    const unknownBatchCellsRef = {
      current: new Map([
        ['2,3', { actionId: 401, wsGen: 3, x: 2, y: 3, colorId: 4, selectionGen: 9, targetLayer: null, expectedNextLayer: 1, maxLayers: 10 }],
        ['4,5', { actionId: 402, wsGen: 3, x: 4, y: 5, colorId: null, selectionGen: 9, targetLayer: null, expectedNextLayer: 1, maxLayers: 10 }],
      ]),
    };
    const { deps } = makeDeps({
      unknownBatchCellsRef,
      restoreMultiSelectCellsRef: { current: restoreCells },
      removeMultiSelectCellsRef: { current: removeCells },
      scheduleMultiSelectPlanRef: { current: schedulePlan },
      multiSelectSelectionGenRef: { current: 9 },
      sentActionQueueRef: {
        current: [
          { id: 401, x: 2, y: 3, mode: 2, colorId: 4, costAp: 1, costKnown: true, wasBatch: true, timedOut: true, batchSelectionGen: 9, batchTargetLayer: null, batchExpectedNextLayer: 1, batchMaxLayers: 10 },
          { id: 402, x: 4, y: 5, mode: 0, colorId: 0, costAp: 1, costKnown: true, wasBatch: true, timedOut: true, batchSelectionGen: 9, batchTargetLayer: null, batchExpectedNextLayer: 1, batchMaxLayers: 10 },
        ],
      },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. 失敗応答 -> AP未消費なので復元される
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_ERROR, ap: 50, targetFaction: 0, costAp: 0, message: 'err' },
    } as MessageEvent);
    expect(unknownBatchCellsRef.current.has('2,3')).toBe(false);
    expect(restoreCells).toHaveBeenCalledWith([{ x: 2, y: 3, colorId: 4 }]);

    // 2. 成功応答 -> AP消費済みなので復元されない
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 49, targetFaction: 0, costAp: 1 },
    } as MessageEvent);
    expect(unknownBatchCellsRef.current.has('4,5')).toBe(false);
    expect(restoreCells).toHaveBeenCalledTimes(1);
    expect(removeCells).toHaveBeenCalledWith([{ x: 4, y: 5 }]);
  });

  it.each([
    ['宗主国から保護国', 2, true],
    ['保護国から宗主国', 3, true],
    ['同盟国', 4, true],
    ['自国', 1, false],
    ['敵領の減層', 5, false],
  ] as const)('成功ACKの確定領有者に従い支援色を選ぶ %s', (_, appliedOwner, support) => {
    const { deps } = makeDeps({
      sentActionQueueRef: { current: [{ id: 501, x: 2, y: 2, mode: 0, colorId: 1, costAp: 3, costKnown: true }] },
    });
    const cur = deps.params.stateRef.current;
    Object.assign(cur, {
      factions: [1, 2, 3, 4, 5].map(id => ({ id, color_id: id + 3 })),
      diplomacy: {
        alliances: [{ id: 8, members: [1, 4] }],
        protectorates: appliedOwner === 3
          ? [{ id: 7, suzerain_faction_id: 3, protectorate_faction_id: 1 }]
          : [{ id: 7, suzerain_faction_id: 1, protectorate_faction_id: 2 }],
        wars: [1, 2, 3, 4].map(id => ({ war_id: 9, faction_a: id, faction_b: 5 })),
        campaigns: [{ id: 9, members: [1, 2, 3, 4, 5].map(id => ({
          id, joined: true, alive: true, attacking: id === 5,
          alliance_id: id === 1 || id === 4 ? 8 : null,
          protectorate_id: id === (appliedOwner === 3 ? 3 : 1) ? 7 : null,
        })) }],
      },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 47, costAp: 3,
      appliedOwner, appliedLayers: 1 } } as MessageEvent);
    const fx = deps.params.fxListRef.current[0];
    if (support) expect(fx).toMatchObject({ kind: 'support', accent: tint(appliedOwner + 3) });
    else expect(fx.kind).not.toBe('support');
  });

  it.each([
    ['保護解除が先着', true, false, 'support:9', 2],
    ['支援ACKが先着', true, true, 'support:9', 2],
    ['保護成立の一覧が未着', false, false, 'support:9', 2],
    ['古い保護一覧に残る敵領の減層', true, true, 'support:none', 2],
    ['自国取得', false, false, 'support:none', 1],
  ] as const)('確定時の受益国色を維持する %s', (_, before, atAck, message, appliedOwner) => {
    const { deps } = makeDeps({
      sentActionQueueRef: { current: [{ id: 501, x: 2, y: 2, mode: 0, colorId: 1, costAp: 3, costKnown: true }] },
    });
    const cur = deps.params.stateRef.current;
    const update = (active: boolean) => Object.assign(cur, {
      factions: [{ id: 1, color_id: 1 }, { id: 2, color_id: 5 }],
      diplomacy: { alliances: [], wars: [], campaigns: [], protectorates: active
        ? [{ id: 7, suzerain_faction_id: 1, protectorate_faction_id: 2 }] : [] },
    });
    update(before);
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    update(atAck);
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 47,
      costAp: 3, appliedOwner, appliedLayers: 1, message } } as MessageEvent);
    update(false);
    const fx = deps.params.fxListRef.current[0];
    if (message === 'support:9') expect(fx).toMatchObject({ kind: 'support', accent: tint(9) });
    else expect(fx.kind).not.toBe('support');
  });

  it('開戦と同時に相手が滅亡した成功応答では交戦関係を補完せず、AP同期とキュー順を維持する', () => {
    const syncUserAp = vi.fn();
    const setDiplomacy = vi.fn();
    const scheduleDiplomacyRefreshNow = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      setDiplomacy,
      scheduleDiplomacyRefreshNow,
      sentActionQueueRef: {
        current: [
          { id: 501, x: 2, y: 2, mode: 0, colorId: 1, costAp: 3, costKnown: true, warTargetFactionId: 7 },
          { id: 502, x: 3, y: 2, mode: 0, colorId: 1, costAp: 1, costKnown: true },
        ],
      },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // サーバーが targetFaction: 7（滅亡した相手勢力ID）付きで STATUS_OK を返した場合、交戦補完しない
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 47, targetFaction: 7, costAp: 3 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(47);
    expect(setDiplomacy).not.toHaveBeenCalled();
    expect(scheduleDiplomacyRefreshNow).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);
    expect(deps.params.sentActionQueueRef.current[0].id).toBe(502);
  });

  it('包囲同期は暫定盤面(authoritative=false)で基準を更新せず、同一接続内の版ダウン復元にも対応する', async () => {
    const fetchSpy = vi
      .spyOn(globalThis, 'fetch')
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ board_version: 120, cells: [[5, 2, 3]] }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      );
    const { deps } = makeDeps();
    const cellIdx = 5;
    const encSync = createEncirclementSyncController({
      encirclementTicksMapRef: deps.params.encirclementTicksMapRef,
      logicWorkerRef: deps.params.logicWorkerRef,
      refreshActiveInspectRef: { current: vi.fn() },
      scheduleMultiSelectPlanRef: deps.params.scheduleMultiSelectPlanRef,
      unmountedRef: { current: false },
    });

    // 1. 接続1の正規盤面 (boardVersion=500) で基準を設定
    encSync.noteSnapshotBoardVersion(500, 1, true);
    // 2. 暫定盤面 (authoritative=false, wsConnSeq=2, boardVersion=999) では基準を変更しない
    encSync.noteSnapshotBoardVersion(999, 2, false);
    // 3. 同一接続(wsConnSeq=1)でバックアップ復元により版が 120 へ下がった正規盤面を受理
    encSync.noteSnapshotBoardVersion(120, 1, true);

    await encSync.refreshEncirclementTicks();
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
      ownerFactionId: 2,
      ticks: 3,
    });
    fetchSpy.mockRestore();
  });

});

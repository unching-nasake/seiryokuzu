import { createEncirclementSyncController } from './encirclementSync';
import { replayPendingUserEvents } from '../useMetadataSync';
import { LAYER_HEATMAP_VALUE_MIN_ZOOM } from '../../../shared/layerHeatmap';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  FALLBACK_PATCH_STRIDE,
  MAX_LAYERS,
  packCellToRgba8ui,
  STATUS_ERROR,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
} from '../../../shared/protocol';
import type { SharedBoardBuffers } from '../../../shared/sab';
import type { BatchActionOutcome } from '../../appHelpers';
import type { UnknownOutcomeBatchCell } from '../../multiSelect/types';
import {
  createNetWorkerMessageHandler,
  createServerEventDispatcher,
  type NetWorkerHandlerDeps,
} from './netWorkerHandler';
import * as sound from '../../../shared/sound';

type SentActionItem = NetWorkerHandlerDeps['params']['sentActionQueueRef']['current'][number];

function makeDeps(overrides?: Partial<NetWorkerHandlerDeps['params']>) {
  const bw = 4;
  const bh = 4;
  const rawCells = new Uint8Array(bw * bh * CELL_BYTES);
  const gpuTex = new Uint8Array(bw * bh * 4);
  const buffers: SharedBoardBuffers = {
    sabEnabled: false,
    boardWidth: bw,
    boardHeight: bh,
    rawCellsBuffer: rawCells.buffer,
    gpuTexBuffer: gpuTex.buffer,
    rawCells,
    gpuTex,
    fallbackRev: 0,
    terrainRev: 0,
  };
  const rejectAllBatchWaiters = vi.fn();
  const setWsConnected = vi.fn();
  const syncUserAp = vi.fn();
  const logicPostMessage = vi.fn();
  const uploadDirtyRect = vi.fn();
  const requestRender = vi.fn();

  const params = {
    buffersRef: { current: buffers },
    bufferGenRef: { current: 1 },
    wsGenRef: { current: 3 },
    timelapseModeRef: { current: false },
    encirclementTicksMapRef: { current: new Map([[0, { ownerFactionId: 2, ticks: 1 }]]) },
    sentActionQueueRef: { current: [] as SentActionItem[] },
    batchActionWaitersRef: { current: new Map<number, (o: BatchActionOutcome) => void>() },
    rejectAllBatchWaitersRef: { current: rejectAllBatchWaiters },
    onlineCountFromWsRef: { current: true },
    hasWsConnectedOnceRef: { current: false },
    wsDisconnectToastShownRef: { current: false },
    wsDisconnectTimerRef: { current: null },
    setWsConnected,
    addToast: vi.fn(),
    scheduleNotifReconnectFetch: vi.fn(),
    stateRef: {
      current: {
        user: { id: 1, faction_id: 1, ap: 50 },
        factions: [{ id: 1, color_id: 1, initial_core_used: 0 }],
        season: { game_rules: { initial_core_quota: 500 } },
        actionMode: 0,
        selectedColorId: 1,
      },
    },
    seasonInitializedRef: { current: true },
    logicWorkerRef: { current: { postMessage: logicPostMessage } },
    notifyMinimapListeners: vi.fn(),
    cessionEditActiveRef: { current: false },
    cessionPreviewRef: { current: null },
    labelDirtyRef: { current: false },
    scheduleListFactions: vi.fn(),
    removeMultiSelectCellsRef: { current: vi.fn() },
    scheduleMultiSelectPlanRef: { current: vi.fn() },
    autoPaintEditActiveRef: { current: false },
    modalRef: { current: null },
    scheduleAutoPaintSummaryRefreshRef: { current: vi.fn() },
    setLogsLiveSignal: vi.fn(),
    hoverInfoRef: { current: null },
    setPendingWar: vi.fn(),
    fxListRef: { current: [] },
    recordRecentColor: vi.fn(),
    syncUserAp,
    onActionApplied: vi.fn(),
    ...overrides,
  } as unknown as NetWorkerHandlerDeps['params'];

  const deps = {
    params,
    renderer: {
      overlayMode: 0,
      uploadDirtyRect,
      requestRender,
    },
    logicWorker: { postMessage: logicPostMessage },
    scheduleLabelRecompute: vi.fn(),
    scheduleActiveInspectRefresh: vi.fn(),
    scheduleJitteredEncirclementTicksRefresh: vi.fn(),
  } as unknown as NetWorkerHandlerDeps;

  return {
    deps,
    buffers,
    rejectAllBatchWaiters,
    setWsConnected,
    syncUserAp,
    logicPostMessage,
    uploadDirtyRect,
  };
}

describe('netWorkerHandler', () => {
  it.each(['alliance_notice', 'alliance_invited', 'campaign_notice'])(
    '本人確定前の %s は通知先と同じセッションでのみ再生する',
    type => {
      const { deps } = makeDeps({
        userInitializedRef: { current: false }, pendingUserEventsRef: { current: [] },
        wsSessionIdentityRef: { current: null },
      });
      const dispatch = vi.fn();
      const handler = createNetWorkerMessageHandler(deps, dispatch);
      const send = (wsConnSeq: number, event: object) =>
        handler({ data: { type: 'serverEvent', wsGen: 3, wsConnSeq, event } } as MessageEvent);
      const ready = (seq: number, session: string) =>
        send(seq, { type: 'ws_session_ready', user_id: 1, logout_id: session, conn_id: seq });
      const old = { type, title: '旧通知', message: '旧本文', invited: 1 };
      const current = { type, title: '現通知', message: '現本文', invited: 1 };
      ready(1, 'old');
      send(1, old);
      ready(2, 'current');
      send(2, current);
      expect(dispatch).not.toHaveBeenCalled();

      const p = deps.params;
      Object.assign(p.stateRef.current.user!, { logout_id: 'current' });
      replayPendingUserEvents({
        clearUserInitRetry: vi.fn(), userInitializedRef: p.userInitializedRef,
        pendingUserEventsRef: p.pendingUserEventsRef, replayContextRef: { current: null },
        replayItemQueuedAtRef: { current: 0 }, preReloadFactionIdRef: { current: 0 },
        unmountedRef: { current: false }, wsGenRef: p.wsGenRef, stateRef: p.stateRef,
        processServerEvent: dispatch,
      });
      expect(dispatch.mock.calls).toEqual([[current, 3]]);
      dispatch.mockClear();
      send(1, old);
      ready(3, 'other');
      send(3, old);
      expect(dispatch).not.toHaveBeenCalled();
      Object.assign(p.stateRef.current.user!, { logout_id: 'other' });
      send(3, current);
      expect(dispatch.mock.calls).toEqual([[current, 3]]);
    }
  );

  it('同盟通知の受信者を確認できないときは、受信本文を使わずに本人の履歴を再取得する', () => {
    const scheduleNotifReconnectFetch = vi.fn();
    const { deps } = makeDeps({
      userInitializedRef: { current: true }, wsSessionIdentityRef: { current: null },
      scheduleNotifReconnectFetch,
    });
    Object.assign(deps.params.stateRef.current.user!, { logout_id: 'current' });
    const dispatch = vi.fn();
    const handler = createNetWorkerMessageHandler(deps, dispatch);
    const send = (event: object) =>
      handler({ data: { type: 'serverEvent', wsGen: 3, wsConnSeq: 1, event } } as MessageEvent);
    const notice = { type: 'alliance_notice', title: '盟主交代', message: '自勢力が盟主になりました。' };
    send(notice);
    send({ type: 'ws_session_ready', user_id: 2, logout_id: 'other', conn_id: 1 });
    send(notice);
    expect(dispatch).not.toHaveBeenCalled();
    expect(scheduleNotifReconnectFetch).toHaveBeenCalledTimes(2);
  });

  it('申請通知は本人確定まで保留し、旧接続から受信した通知本文は使わない', () => {
    const scheduleNotifReconnectFetch = vi.fn();
    const pushNotification = vi.fn();
    const { deps } = makeDeps({
      userInitializedRef: { current: false }, pendingUserEventsRef: { current: [] },
      scheduleNotifReconnectFetch, pushNotification, requestOverlayRedrawRef: { current: vi.fn() },
    });
    const dispatch = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, dispatch);
    const send = (wsConnSeq: number, event: object) =>
      handler({ data: { type: 'serverEvent', wsGen: 3, wsConnSeq, event } } as MessageEvent);
    const notice = { type: 'alliance_request_notice' };
    send(1, notice);
    expect(scheduleNotifReconnectFetch).not.toHaveBeenCalled();
    const queued = deps.params.pendingUserEventsRef.current;
    expect(queued).toHaveLength(1);
    send(2, { type: 'ws_session_ready', user_id: 1, logout_id: 'current', conn_id: 2 });
    Object.assign(deps.params.stateRef.current.user!, { logout_id: 'current' });
    deps.params.userInitializedRef.current = true;
    send(1, notice);
    expect(scheduleNotifReconnectFetch).not.toHaveBeenCalled();
    dispatch(queued[0].event, 3);
    expect(scheduleNotifReconnectFetch).toHaveBeenCalledTimes(1);
    send(2, { type: 'alliance_notice', title: '同盟加盟申請', message: '旧本文' });
    expect(pushNotification).not.toHaveBeenCalled();
  });

  it('再同期は受信バッファを直接転送し、包囲情報を遅延取得する', () => {
    const { deps, buffers, logicPostMessage } = makeDeps();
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
    const rawBytes = buffers.rawCells.slice().buffer;
    new Uint8Array(rawBytes)[0] = 1;
    createNetWorkerMessageHandler(deps, vi.fn())({ data: {
      type: 'snapshotReady', boardWidth: 4, boardHeight: 4, rawBytes,
      gpuBytes: buffers.gpuTex.slice().buffer,
    } } as MessageEvent);
    expect(buffers.rawCells[0]).toBe(1);
    expect(logicPostMessage.mock.calls[0][0].rawCellsBuffer).toBe(rawBytes);
    expect(logicPostMessage.mock.calls[0][1][0]).toBe(rawBytes);
    expect(deps.scheduleJitteredEncirclementTicksRefresh).toHaveBeenCalledWith(true);
  });

  beforeEach(() => {
    if (typeof (globalThis as { window?: unknown }).window === 'undefined') {
      (globalThis as { window?: unknown }).window = globalThis;
    }
  });

  it('wsStatus は旧世代イベントを無視し、現世代の切断時に待機中バッチと送信キューを破棄する', () => {
    const { deps, rejectAllBatchWaiters, setWsConnected } = makeDeps();
    deps.params.sentActionQueueRef.current.push({
      id: 1,
      x: 0,
      y: 0,
      mode: 0,
      colorId: 1,
      costAp: 1,
      costKnown: true,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 旧世代 (wsGen=2 !== 3) は無視される
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 2 } } as MessageEvent);
    expect(setWsConnected).not.toHaveBeenCalled();
    expect(rejectAllBatchWaiters).not.toHaveBeenCalled();

    // 現世代の切断は waiter を一括拒否し送信キューを空にする
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    expect(setWsConnected).toHaveBeenCalledWith(false);
    expect(rejectAllBatchWaiters).toHaveBeenCalledTimes(1);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
  });

  it('同一 wsGen で切断処理前に再同期が完了しても、旧物理接続の失敗通知・遅延応答や空キュー応答で新操作の結果を消費しない', () => {
    const boardSyncedRef = { current: true };
    const boardSyncConnSeqRef = { current: 1 as number | null };
    const syncUserAp = vi.fn();
    const addToast = vi.fn();
    const batchWaiter = vi.fn();
    const { deps } = makeDeps({
      wsGenRef: { current: 3 },
      boardSyncedRef,
      boardSyncConnSeqRef,
      syncUserAp,
      addToast,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. 切断通知処理前にメイン側が旧物理接続番号(1)で操作を積む
    deps.params.sentActionQueueRef.current.push({
      id: 10,
      x: 1,
      y: 1,
      mode: 0,
      colorId: 1,
      costAp: 1,
      costKnown: true,
      wsConnSeq: 1,
    });

    // 2. 切断 → 同一 wsGen=3 で自動再接続・再同期完了(wsConnSeq=2) を受信
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    expect(boardSyncConnSeqRef.current).toBeNull();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);

    // 空キュー状態で届いた旧接続の遅延 actionResult は無視される
    handler({
      data: { type: 'actionResult', wsGen: 3, wsConnSeq: 1, status: STATUS_OK, ap: 10, costAp: 1 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 3, wsConnSeq: 2 },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(true);
    expect(boardSyncConnSeqRef.current).toBe(2);

    // 3. 新接続(wsConnSeq=2)で正常な新操作を送信キューへ積む
    deps.params.batchActionWaitersRef.current.set(200, batchWaiter);
    deps.params.sentActionQueueRef.current.push({
      id: 11,
      x: 2,
      y: 2,
      mode: 0,
      colorId: 1,
      costAp: 1,
      costKnown: true,
      batchActionId: 200,
      wasBatch: true,
      wsConnSeq: 2,
    });

    // 4. 旧操作(id=10, wsConnSeq=1)の actionSendFailed と旧接続(wsConnSeq=1)の遅延 actionResult が届いても新操作(id=11)は消費されない
    handler({
      data: {
        type: 'actionSendFailed',
        actionId: 10,
        wsGen: 3,
        wsConnSeq: 1,
        message: '接続が再確立されました。再度お試しください',
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);
    expect(deps.params.sentActionQueueRef.current[0].id).toBe(11);
    expect(batchWaiter).not.toHaveBeenCalled();

    handler({
      data: { type: 'actionResult', wsGen: 3, wsConnSeq: 1, status: STATUS_ERROR, ap: 20, costAp: 0, message: 'old error' },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);
    expect(batchWaiter).not.toHaveBeenCalled();
    expect(syncUserAp).not.toHaveBeenCalled();

    // 5. 新接続(wsConnSeq=2)の正常な actionResult だけが新操作(id=11)を解決する
    handler({
      data: { type: 'actionResult', wsGen: 3, wsConnSeq: 2, status: STATUS_OK, ap: 49, costAp: 1 },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(batchWaiter).toHaveBeenCalledWith({ kind: 'ok', ap: 49, costAp: 1 });
    expect(syncUserAp).toHaveBeenCalledWith(49);
  });

  it('色のみ・画面外の差分では層数を描き直さず世代欠落時は再描画する', () => {
    const { deps } = makeDeps();
    Object.assign(deps.renderer, {
      camera: { zoom: 20, cx: 0.5, cy: 0.5 }, overlayMode: 2,
      getCssSize: () => ({ width: 16, height: 16 }), lastCommittedSabSeq: 2,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    function dirty(layerBounds: number[] | null, writtenSeq?: number) {
      deps.params.labelDirtyRef.current = false;
      handler({ data: { type: 'dirtyRect', minX: 0, minY: 0, maxX: 3, maxY: 3,
        hasFactionChange: false, layerBounds, writtenSeq } } as MessageEvent);
      return deps.params.labelDirtyRef.current;
    }
    expect([dirty(null), dirty([3, 3, 3, 3]), dirty([0, 0, 0, 0]), dirty(null, 8)])
      .toEqual([false, false, true, true]);
  });

  it('レイヤー数値の表示倍率以上でだけ差分による再描画を要求する', () => {
    const { deps } = makeDeps();
    const camera = { zoom: LAYER_HEATMAP_VALUE_MIN_ZOOM - 1 };
    Object.assign(deps.renderer, { camera, overlayMode: 2 });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const event = { data: { type: 'dirtyRect', minX: 0, minY: 0, maxX: 0, maxY: 0, hasFactionChange: false } } as MessageEvent;
    handler(event);
    expect(deps.params.labelDirtyRef.current).toBe(false);
    camera.zoom++;
    handler(event);
    expect(deps.params.labelDirtyRef.current).toBe(true);
  });

  it('勢力名OFFでもキャプチャ範囲ドラッグ中に所有権変化の差分が来たらオーバーレイ再描画を要求する', () => {
    const { deps } = makeDeps({
      autoPaintEditActiveRef: { current: true },
      autoPaintRectDragRef: {
        current: { active: true, kind: 'capture', pointerId: 1, startX: 0, startY: 0, curX: 2, curY: 2, moved: true },
      },
      showFactionNamesRef: { current: false },
    } as Partial<NetWorkerHandlerDeps['params']>);
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 所有権変化なしでは不要な labelDirty を立てない
    handler({
      data: { type: 'dirtyRect', minX: 0, minY: 0, maxX: 0, maxY: 0, hasFactionChange: false },
    } as MessageEvent);
    expect(deps.params.labelDirtyRef.current).toBe(false);

    // 所有権変化ありで labelDirty=true になる
    handler({
      data: { type: 'dirtyRect', minX: 0, minY: 0, maxX: 0, maxY: 0, hasFactionChange: true, writtenSeq: 8 },
    } as MessageEvent);
    expect(deps.params.labelDirtyRef.current).toBe(true);
    expect(deps.renderer.uploadDirtyRect).toHaveBeenLastCalledWith(
      deps.params.buffersRef.current?.gpuTex,
      0,
      0,
      0,
      0,
      deps.params.buffersRef.current?.ctrl,
      8
    );
  });

  it('dirtyRectFallback は非SABバッファへパッチ適用し fallbackRev 更新と包囲経過 prune を行う', () => {
    const { deps, buffers, uploadDirtyRect, logicPostMessage } = makeDeps();
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const view = new DataView(patchBuf);
    const bytes = new Uint8Array(patchBuf);
    view.setUint16(0, 0, true); // x=0
    view.setUint16(2, 0, true); // y=0
    // 8B cell: land=1, faction_id=1 (元の所有者2から変化)
    bytes[4] = 1;
    bytes[8] = 1;
    bytes[9] = 0;
    // 4B gpuTex
    bytes[12] = 11;
    bytes[13] = 22;
    bytes[14] = 33;
    bytes[15] = 44;

    handler({
      data: {
        type: 'dirtyRectFallback',
        bufferGen: 1,
        boardWidth: 4,
        boardHeight: 4,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        count: 1,
        patchBytes: patchBuf,
        assimilationRequiredTicks: 10,
        maxLayers: MAX_LAYERS,
      },
    } as MessageEvent);

    expect(buffers.rawCells[0]).toBe(1);
    expect(buffers.rawCells[4]).toBe(1);
    expect(Array.from(buffers.gpuTex.slice(0, 4))).toEqual([11, 22, 33, 44]);
    expect(buffers.fallbackRev).toBe(1);
    expect(deps.params.encirclementTicksMapRef.current.has(0)).toBe(false);
    expect(uploadDirtyRect).toHaveBeenCalledTimes(1);
    expect(logicPostMessage).toHaveBeenCalled();
  });

  it('dirtyRectFallback は最大層数・同化Tick変更後の旧差分や設定省略差分を現行ルールで再パックする', () => {
    const { deps, buffers } = makeDeps({
      stateRef: {
        current: {
          user: { id: 1, faction_id: 1, ap: 50 },
          factions: [{ id: 1, color_id: 1, initial_core_used: 0 }],
          season: {
            game_rules: {
              initial_core_quota: 500,
              max_layers: 30,
              assimilation_required_ticks: 20,
            },
          },
          actionMode: 0,
          selectedColorId: 1,
        },
      } as unknown as NetWorkerHandlerDeps['params']['stateRef'],
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 20層・同化10Tick のセルを旧ルール (maxLayers=10, req=10) でパックした差分を作る
    const rawSample = new Uint8Array(CELL_BYTES);
    rawSample[0] = 1; // land
    rawSample[1] = 7; // colorId=7
    rawSample[2] = 20; // rawLayers=20
    rawSample[3] = 10 << 1; // assimilationTicks=10, isCore=false
    rawSample[4] = 3; // factionId=3
    rawSample[5] = 0;

    const staleGpu = new Uint8Array(4);
    packCellToRgba8ui(rawSample, 0, staleGpu, 10, 10);
    const expectedGpu = new Uint8Array(4);
    packCellToRgba8ui(rawSample, 0, expectedGpu, 20, 30);
    expect(Array.from(staleGpu)).not.toEqual(Array.from(expectedGpu));

    const makePatch = (x: number, y: number) => {
      const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
      const view = new DataView(patchBuf);
      const bytes = new Uint8Array(patchBuf);
      view.setUint16(0, x, true);
      view.setUint16(2, y, true);
      bytes.set(rawSample, 4);
      bytes.set(staleGpu, 12);
      return patchBuf;
    };

    // 1) 旧ルール付きで後着した差分
    handler({
      data: {
        type: 'dirtyRectFallback',
        bufferGen: 1,
        boardWidth: 4,
        boardHeight: 4,
        minX: 1,
        minY: 0,
        maxX: 1,
        maxY: 0,
        count: 1,
        patchBytes: makePatch(1, 0),
        assimilationRequiredTicks: 10,
        maxLayers: 10,
      },
    } as MessageEvent);
    expect(Array.from(buffers.gpuTex.slice(4, 8))).toEqual(Array.from(expectedGpu));
    expect(buffers.rawCells[CELL_BYTES + 2]).toBe(20);

    // 2) ルール省略の差分も現行ルールで再パックされる
    handler({
      data: {
        type: 'dirtyRectFallback',
        bufferGen: 1,
        boardWidth: 4,
        boardHeight: 4,
        minX: 2,
        minY: 0,
        maxX: 2,
        maxY: 0,
        count: 1,
        patchBytes: makePatch(2, 0),
      },
    } as MessageEvent);
    expect(Array.from(buffers.gpuTex.slice(8, 12))).toEqual(Array.from(expectedGpu));
    expect(buffers.rawCells[2 * CELL_BYTES + 2]).toBe(20);
  });

  it('actionResult はタイムアウト墓石を FIFO 消費した上で後続の有効 batchWaiter を解決する', () => {
    const { deps, syncUserAp } = makeDeps();
    const waiter = vi.fn();
    deps.params.batchActionWaitersRef.current.set(2, waiter);
    deps.params.sentActionQueueRef.current.push(
      {
        id: 1,
        x: 0,
        y: 0,
        mode: 0,
        colorId: 1,
        costAp: 1,
        costKnown: true,
        timedOut: true,
        wasBatch: true,
      },
      {
        id: 2,
        x: 1,
        y: 0,
        mode: 0,
        colorId: 1,
        costAp: 1,
        costKnown: true,
        batchActionId: 2,
        wasBatch: true,
      }
    );
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1発目の応答は墓石 (id=1) を消費するだけ（waiter 2 は呼ばれない）
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 49, costAp: 1 },
    } as MessageEvent);
    expect(waiter).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);

    // 2発目の応答で id=2 の waiter が解決される
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 48, costAp: 1 },
    } as MessageEvent);
    expect(waiter).toHaveBeenCalledWith({ kind: 'ok', ap: 48, costAp: 1 });
    expect(syncUserAp).toHaveBeenLastCalledWith(48);
  });

  it.each([
    { timedOut: false, eventFirst: false },
    { timedOut: true, eventFirst: false },
    { timedOut: false, eventFirst: true },
    { timedOut: true, eventFirst: true },
  ])('開戦成功時は交戦ペアを一度だけ追加し外交同期を維持する timedOut=$timedOut eventFirst=$eventFirst', ({ timedOut, eventFirst }) => {
    const setDiplomacy = vi.fn();
    const diplomacyGenRef = { current: 4 };
    const { deps } = makeDeps({
      diplomacyGenRef,
      scheduleDiplomacyRefreshNow: vi.fn(),
      pushNotification: vi.fn(),
      requestOverlayRedrawRef: { current: vi.fn() },
      setDiplomacy,
      stateRef: {
        current: {
          user: { id: 1, faction_id: 1, ap: 50 },
          factions: [{ id: 1, color_id: 1, initial_core_used: 0 }],
          diplomacy: { wars: [], ceasefire_proposals: [], truces: [] },
          season: { game_rules: { initial_core_quota: 500 } },
          actionMode: 0,
          selectedColorId: 1,
        },
      } as unknown as NetWorkerHandlerDeps['params']['stateRef'],
    });
    deps.params.sentActionQueueRef.current.push({
      id: 10,
      x: 2,
      y: 3,
      mode: 0,
      colorId: 0,
      costAp: 5,
      costKnown: true,
      warTargetFactionId: 7,
      timedOut,
      wasBatch: timedOut,
    });
    if (eventFirst) {
      createServerEventDispatcher(deps)({
        type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 7,
      });
      // 予約された外交取得の開始を再現する
      diplomacyGenRef.current += 1;
    }

    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    handler({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 45, costAp: 5 },
    } as MessageEvent);

    expect(diplomacyGenRef.current).toBe(eventFirst ? 6 : 5);
    expect(deps.params.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);
    expect(deps.params.stateRef.current.diplomacy.wars).toEqual([
      expect.objectContaining({
        faction_a: 1,
        faction_b: 7,
        attacker_faction_id: 1,
        defender_faction_id: 7,
      }),
    ]);
    expect(setDiplomacy).toHaveBeenCalledTimes(1);
  });

  it('喪失前の単発送信に対する遅延 WAR_CONFIRM ではモーダルを再生成せず FIFO・AP同期・成功反映を維持し、復旧後の新規操作は確認できる', () => {
    const setPendingWar = vi.fn();
    const onActionApplied = vi.fn();
    const glContextStatusRef = { current: 'ok' as const };
    const glContextLossSeqRef = { current: 1 }; // 0 -> 1 で喪失を経た状態
    const { deps, syncUserAp } = makeDeps({
      glContextStatusRef,
      glContextLossSeqRef,
      setPendingWar,
      onActionApplied,
    });
    deps.params.sentActionQueueRef.current.push(
      {
        id: 1,
        x: 1,
        y: 1,
        mode: 0,
        colorId: 0,
        costAp: 2,
        costKnown: true,
        glLossSeq: 0, // 喪失前
      },
      {
        id: 2,
        x: 2,
        y: 2,
        mode: 0,
        colorId: 0,
        costAp: 1,
        costKnown: true,
        glLossSeq: 0, // 喪失前の成功済みアクション
      },
      {
        id: 3,
        x: 3,
        y: 3,
        mode: 0,
        colorId: 0,
        costAp: 4,
        costKnown: true,
        glLossSeq: 1, // 復旧後の新規アクション
      }
    );

    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1) 喪失前アクションへの遅延 WAR_CONFIRM: FIFO 消費 + AP 同期のみ行い setPendingWar は呼ばない
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 48,
        targetFaction: 7,
        costAp: 5,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(2);
    expect(syncUserAp).toHaveBeenLastCalledWith(48);
    expect(setPendingWar).not.toHaveBeenCalled();

    // 2) 喪失前アクションへの遅延 STATUS_OK: 成功反映と AP 同期は維持される
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 47,
        costAp: 1,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);
    expect(syncUserAp).toHaveBeenLastCalledWith(47);
    expect(onActionApplied).toHaveBeenCalledTimes(1);

    // 3) 復旧後の新規アクションへの WAR_CONFIRM: 通常どおりモーダルを開く
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 47,
        targetFaction: 9,
        costAp: 6,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(setPendingWar).toHaveBeenCalledTimes(1);
    expect(setPendingWar).toHaveBeenCalledWith(
      expect.objectContaining({ x: 3, y: 3, targetFactionId: 9, costAp: 6 })
    );
  });

  it('タイムラプス切替で旧表示世代の遅延 WAR_CONFIRM は FIFO 消費と AP 同期のみ行い、ライブ復帰後の新規操作は確認を開く', () => {
    const syncUserAp = vi.fn();
    const setPendingWar = vi.fn();
    const timelapseModeRef = { current: false };
    const liveViewGenRef = { current: 1 };
    const { deps } = makeDeps({
      syncUserAp,
      setPendingWar,
      timelapseModeRef,
      liveViewGenRef,
    });
    deps.params.sentActionQueueRef.current.push(
      {
        id: 101,
        x: 1,
        y: 1,
        mode: 0,
        colorId: 0,
        costAp: 5,
        costKnown: true,
        liveViewGen: 1, // タイムラプス切替前のアクション
      },
      {
        id: 102,
        x: 2,
        y: 2,
        mode: 0,
        colorId: 0,
        costAp: 4,
        costKnown: true,
        liveViewGen: 1, // タイムラプス切替前のアクション（ライブ復帰後に遅延到着するケース）
      },
      {
        id: 103,
        x: 3,
        y: 3,
        mode: 0,
        colorId: 0,
        costAp: 6,
        costKnown: true,
        liveViewGen: 2, // ライブ復帰後の新規アクション
      }
    );

    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // タイムラプスへ切替（世代インクリメント + タイムラプスモード ON）
    liveViewGenRef.current = 2;
    timelapseModeRef.current = true;

    // 1) タイムラプス中の遅延 WAR_CONFIRM: FIFO 消費 + AP 同期のみ
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 45,
        targetFaction: 7,
        costAp: 5,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(2);
    expect(syncUserAp).toHaveBeenLastCalledWith(45);
    expect(setPendingWar).not.toHaveBeenCalled();

    // ライブ表示へ復帰
    timelapseModeRef.current = false;

    // 2) ライブ復帰後に旧世代(liveViewGen=1)の遅延 WAR_CONFIRM が到着: 世代不一致のため無視し FIFO・AP のみ更新
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 44,
        targetFaction: 8,
        costAp: 4,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);
    expect(syncUserAp).toHaveBeenLastCalledWith(44);
    expect(setPendingWar).not.toHaveBeenCalled();

    // 3) ライブ復帰後の新規操作(liveViewGen=2)に対する WAR_CONFIRM: 正常に開戦確認モーダルを開く
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 44,
        targetFaction: 9,
        costAp: 6,
      },
    } as MessageEvent);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(setPendingWar).toHaveBeenCalledTimes(1);
    expect(setPendingWar).toHaveBeenCalledWith(
      expect.objectContaining({ x: 3, y: 3, targetFactionId: 9, costAp: 6, liveViewGen: 2 })
    );
  });

  it('タイムアウト後に遅れて届いた成功応答は同じ選択世代かつ目標到達を確認できたときだけ選択から外す', () => {
    const selectionGenRef = { current: 5 };
    const removeCells = vi.fn();
    const schedulePlan = vi.fn();
    const { deps, buffers } = makeDeps({
      multiSelectSelectionGenRef: selectionGenRef,
      removeMultiSelectCellsRef: { current: removeCells },
      scheduleMultiSelectPlanRef: { current: schedulePlan },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 盤面 (1,1) を自勢力(1) 1層 に設定
    const off = (1 * 4 + 1) * CELL_BYTES;
    buffers.rawCells[off] = 1;
    buffers.rawCells[off + 2] = 1;
    buffers.rawCells[off + 4] = 1;

    // ケース1: 目標3層に対して1層目の遅延成功 → まだ目標未達なので外さず再計算のみ
    deps.params.sentActionQueueRef.current.push({
      id: 101,
      x: 1,
      y: 1,
      mode: 0,
      colorId: 0,
      costAp: 1,
      costKnown: true,
      wasBatch: true,
      timedOut: true,
      batchSelectionGen: 5,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 1,
      batchMaxLayers: 10,
    });
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 49, costAp: 1 } } as MessageEvent);
    expect(removeCells).not.toHaveBeenCalled();
    expect(schedulePlan).toHaveBeenCalledTimes(1);

    // ケース2: 3層到達済みだが、ユーザーが選び直して選択世代が変わった → 外さず再計算のみ
    buffers.rawCells[off + 2] = 3;
    selectionGenRef.current = 6;
    deps.params.sentActionQueueRef.current.push({
      id: 102,
      x: 1,
      y: 1,
      mode: 0,
      colorId: 0,
      costAp: 1,
      costKnown: true,
      wasBatch: true,
      timedOut: true,
      batchSelectionGen: 5,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 3,
      batchMaxLayers: 10,
    });
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 48, costAp: 1 } } as MessageEvent);
    expect(removeCells).not.toHaveBeenCalled();
    expect(schedulePlan).toHaveBeenCalledTimes(2);

    // ケース3: 同じ選択世代(6)で目標3層到達を確認できた → 選択から外して再計算する
    deps.params.sentActionQueueRef.current.push({
      id: 103,
      x: 1,
      y: 1,
      mode: 0,
      colorId: 0,
      costAp: 1,
      costKnown: true,
      wasBatch: true,
      timedOut: true,
      batchSelectionGen: 6,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 3,
      batchMaxLayers: 10,
    });
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 47, costAp: 1 } } as MessageEvent);
    expect(removeCells).toHaveBeenCalledTimes(1);
    expect(removeCells).toHaveBeenCalledWith([{ x: 1, y: 1 }]);
    expect(schedulePlan).toHaveBeenCalledTimes(3);

    // ケース4: SAB 書込競合で盤面が確認不能なときは外さず再計算する
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 1;
    buffers.ctrl = ctrl;
    deps.params.sentActionQueueRef.current.push({
      id: 104,
      x: 1,
      y: 1,
      mode: 0,
      colorId: 0,
      costAp: 1,
      costKnown: true,
      wasBatch: true,
      timedOut: true,
      batchSelectionGen: 6,
      batchTargetLayer: 3,
      batchExpectedNextLayer: 3,
      batchMaxLayers: 10,
    });
    handler({ data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 46, costAp: 1 } } as MessageEvent);
    expect(removeCells).toHaveBeenCalledTimes(1);
    expect(schedulePlan).toHaveBeenCalledTimes(4);
  });

  it('boardSyncStatus で同期状態を更新し、未同期時は待機中バッチを中断、同期完了時に再見積もりする', () => {
    const boardSyncedRef = { current: true };
    const schedulePlan = vi.fn();
    const { deps, rejectAllBatchWaiters } = makeDeps({
      boardSyncedRef,
      scheduleMultiSelectPlanRef: { current: schedulePlan },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    handler({ data: { type: 'boardSyncStatus', synced: false, wsGen: 3 } } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    expect(rejectAllBatchWaiters).toHaveBeenCalledWith('盤面を再同期中のため一括実行を中断しました');

    handler({ data: { type: 'boardSyncStatus', synced: true, wsGen: 3 } } as MessageEvent);
    expect(boardSyncedRef.current).toBe(true);
    expect(schedulePlan).toHaveBeenCalledTimes(1);

    // 旧 wsGen の通知は無視する
    handler({ data: { type: 'boardSyncStatus', synced: false, wsGen: 2 } } as MessageEvent);
    expect(boardSyncedRef.current).toBe(true);
  });

  it('同一WSで再同期中断した一括の遅延開戦確認・エラー応答は単発確認やエラーに化けずAP同期とFIFO順を維持する', () => {
    const boardSyncedRef = { current: true };
    const setPendingWar = vi.fn();
    const addToast = vi.fn();
    const batchWaiterOutcomes: BatchActionOutcome[] = [];
    const { deps, syncUserAp } = makeDeps({
      boardSyncedRef,
      setPendingWar,
      addToast,
      rejectAllBatchWaitersRef: {
        current: (reason: string) => {
          for (const resolve of deps.params.batchActionWaitersRef.current.values()) {
            resolve({ kind: 'disconnected', message: reason });
          }
          deps.params.batchActionWaitersRef.current.clear();
        },
      },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. 一括送信2件をキューと waiter に積む
    deps.params.sentActionQueueRef.current.push(
      {
        id: 201,
        x: 1,
        y: 1,
        mode: 0,
        colorId: 1,
        costAp: 2,
        costKnown: true,
        batchActionId: 201,
        wasBatch: true,
      },
      {
        id: 202,
        x: 2,
        y: 1,
        mode: 0,
        colorId: 1,
        costAp: 2,
        costKnown: true,
        batchActionId: 202,
        wasBatch: true,
      }
    );
    deps.params.batchActionWaitersRef.current.set(201, (o) => batchWaiterOutcomes.push(o));
    deps.params.batchActionWaitersRef.current.set(202, (o) => batchWaiterOutcomes.push(o));

    // 2. 同一 WS 上で再同期開始 → waiter だけ解除され、FIFO 照合用に sentActionQueue は残る
    handler({ data: { type: 'boardSyncStatus', synced: false, wsGen: 3 } } as MessageEvent);
    expect(batchWaiterOutcomes).toHaveLength(2);
    expect(deps.params.batchActionWaitersRef.current.size).toBe(0);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(2);

    // 3. 中断済み一括の遅延 STATUS_WAR_CONFIRM が届いても単発開戦確認を開かず AP のみ同期する
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 48,
        targetFaction: 9,
        costAp: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(48);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);

    // 4. 中断済み一括の遅延 STATUS_ERROR も単発トーストを出さず AP のみ同期する
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_ERROR,
        ap: 47,
        message: '中断済みエラー',
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(47);
    expect(addToast).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);

    // 5. 後続の通常の単発操作の開戦確認は FIFO 通り正常に開く
    deps.params.sentActionQueueRef.current.push({
      id: 203,
      x: 3,
      y: 2,
      mode: 0,
      colorId: 1,
      costAp: 4,
      costKnown: true,
    });
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 47,
        targetFaction: 11,
        costAp: 4,
      },
    } as MessageEvent);
    expect(setPendingWar).toHaveBeenCalledWith(
      expect.objectContaining({ x: 3, y: 2, targetFactionId: 11, costAp: 4 })
    );
  });

  it('描画喪失前の単発送信に対する遅延 WAR_CONFIRM では確認を開かず、AP同期・成功反映・復旧後の新規確認は維持する', () => {
    const glContextStatusRef: { current: 'ok' | 'lost' | 'failed' } = { current: 'ok' };
    const glContextLossSeqRef = { current: 1 };
    const setPendingWar = vi.fn();
    const onActionApplied = vi.fn();
    const { deps, syncUserAp } = makeDeps({
      glContextStatusRef,
      glContextLossSeqRef,
      setPendingWar,
      onActionApplied,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 描画世代 1 で単発2件を送信（1件目は WAR_CONFIRM、2件目は STATUS_OK が遅延到着する想定）
    deps.params.sentActionQueueRef.current.push(
      {
        id: 301,
        x: 1,
        y: 1,
        mode: 0,
        colorId: 1,
        costAp: 3,
        costKnown: true,
        glLossSeq: 1,
      },
      {
        id: 302,
        x: 2,
        y: 1,
        mode: 0,
        colorId: 1,
        costAp: 2,
        costKnown: true,
        glLossSeq: 1,
      }
    );

    // 描画喪失 → 復旧（描画世代が 1 → 2 に進み、ステータスは ok へ戻る）
    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current = 2;
    glContextStatusRef.current = 'ok';

    // 1件目の遅延 WAR_CONFIRM（旧世代 1）→ 確認モーダルは開かず、AP 同期と FIFO 消費のみ行う
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 49,
        targetFaction: 8,
        costAp: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(49);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(1);

    // 2件目の遅延 STATUS_OK（旧世代 1）→ すでにサーバー確定済みの成功応答は通常どおり反映する
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_OK,
        ap: 47,
        costAp: 2,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenCalledWith(47);
    expect(onActionApplied).toHaveBeenCalledTimes(1);
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);

    // 復旧後の新しい単発送信（現世代 2）の WAR_CONFIRM は通常どおり確認モーダルを開く
    deps.params.sentActionQueueRef.current.push({
      id: 303,
      x: 3,
      y: 3,
      mode: 0,
      colorId: 1,
      costAp: 4,
      costKnown: true,
      glLossSeq: 2,
    });
    handler({
      data: {
        type: 'actionResult',
        wsGen: 3,
        status: STATUS_WAR_CONFIRM,
        ap: 47,
        targetFaction: 12,
        costAp: 4,
      },
    } as MessageEvent);
    expect(setPendingWar).toHaveBeenCalledTimes(1);
    expect(setPendingWar).toHaveBeenCalledWith(
      expect.objectContaining({ x: 3, y: 3, targetFactionId: 12, costAp: 4 })
    );
  });

  it('wsStatus の初回接続・実切断・再接続で包囲割引残高の保持・失効・再取得を正しく切り替える', () => {
    const resetDebt = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const { deps } = makeDeps({
      resetBatchDiscountDebtRef: { current: resetDebt },
      scheduleUserRefresh,
      hasWsConnectedOnceRef: { current: false },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 0. 初回接続開始時の未接続通知: 実切断ではないため初回 /me の残高を失効させない
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    expect(resetDebt).not.toHaveBeenCalled();

    // 1. 初回接続確立（ユーザー未確定 user === null でも）:
    //    残高を消さずに接続前 mapGeneration だけクリアし、接続後の最新残高再取得を必ず予約する
    deps.params.stateRef.current.user = null;
    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
    expect(resetDebt).toHaveBeenCalledTimes(1);
    expect(resetDebt).toHaveBeenLastCalledWith({ preserveDebt: true });
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);

    // 2. 実切断: 旧接続の残高・タイマー・取得中 /me を失効させる
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    expect(resetDebt).toHaveBeenCalledTimes(2);
    expect(resetDebt).toHaveBeenLastCalledWith();

    // 3. ユーザー初期化前（user=null）の再接続でも残高失効＋ /me 再取得を予約する
    deps.params.stateRef.current.user = null;
    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
    expect(resetDebt).toHaveBeenCalledTimes(3);
    expect(resetDebt).toHaveBeenLastCalledWith();
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(2);
  });

  it('初回 /me 完了前に届いた batch_discount_debt_updated は破棄せず pendingUserEvents へ保留する', () => {
    const pendingUserEventsRef = { current: [] as Array<{ event: unknown; wsGen?: number; queuedAtMs: number }> };
    const processServerEvent = vi.fn();
    const { deps } = makeDeps({
      userInitializedRef: { current: false },
      pendingUserEventsRef,
    });
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    const event = {
      type: 'batch_discount_debt_updated',
      user_id: 1,
      faction_id: 1,
      season_id: 1,
      map_generation: 0,
      debt_x100: 35,
      ttl_ms: 55_000,
    };
    handler({ data: { type: 'serverEvent', event, wsGen: 3 } } as MessageEvent);

    expect(processServerEvent).not.toHaveBeenCalled();
    expect(pendingUserEventsRef.current).toHaveLength(1);
    expect(pendingUserEventsRef.current[0]).toMatchObject({ event, wsGen: 3 });
  });

  it('同一 wsGen の自動再接続で旧ソケットの保留残高通知を破棄し、再起動後の盤面世代 0 を受け付ける', () => {
    const pendingUserEventsRef = { current: [] as Array<{ event: { type: string; [k: string]: unknown }; wsGen?: number; queuedAtMs: number }> };
    const resetDebt = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const processServerEvent = vi.fn();
    const { deps } = makeDeps({
      userInitializedRef: { current: false },
      pendingUserEventsRef,
      resetBatchDiscountDebtRef: { current: resetDebt },
      scheduleUserRefresh,
      hasWsConnectedOnceRef: { current: false },
    });
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    // 1. 旧ソケット接続（wsGen=3）で map_generation=1 の残高通知と別イベントが保留される
    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: {
          type: 'batch_discount_debt_updated',
          user_id: 1,
          faction_id: 1,
          season_id: 1,
          map_generation: 1,
          debt_x100: 40,
          ttl_ms: 60_000,
        },
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: { type: 'ap_granted', amount: 10 },
      },
    } as MessageEvent);
    expect(pendingUserEventsRef.current).toHaveLength(2);

    // 2. サーバー再起動で実切断 → 同一 wsGen=3 で自動再接続
    scheduleUserRefresh.mockClear();
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    // 旧ソケットの残高通知だけ破棄され、他の保留イベントは維持される
    expect(pendingUserEventsRef.current.map((i) => i.event.type)).toEqual(['ap_granted']);

    handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);

    // 3. 新ソケット（map_generation=0）からの残高通知は保留され、旧世代 1 の通知は混入しない
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 3,
        event: {
          type: 'batch_discount_debt_updated',
          user_id: 1,
          faction_id: 1,
          season_id: 1,
          map_generation: 0,
          debt_x100: 15,
          ttl_ms: 50_000,
        },
      },
    } as MessageEvent);
    const queuedDebtEvents = pendingUserEventsRef.current.filter(
      (i) => i.event.type === 'batch_discount_debt_updated'
    );
    expect(queuedDebtEvents).toHaveLength(1);
    expect(queuedDebtEvents[0].event.map_generation).toBe(0);
    expect(queuedDebtEvents[0].event.debt_x100).toBe(15);
  });

  it('batchEndSendFailed は現在接続の失敗時のみ回復ハンドラを呼び旧接続は無視する', () => {
    const onBatchEndSendFailed = vi.fn();
    const { deps } = makeDeps({
      wsGenRef: { current: 4 },
      onBatchEndSendFailedRef: { current: onBatchEndSendFailed },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 旧接続の失敗は無視する
    handler({
      data: {
        type: 'batchEndSendFailed',
        batchId: 9,
        wsGen: 3,
      },
    } as MessageEvent);
    expect(onBatchEndSendFailed).not.toHaveBeenCalled();

    // 現在接続の失敗では対象バッチ・接続の回復経路を起動する
    handler({
      data: {
        type: 'batchEndSendFailed',
        batchId: 10,
        wsGen: 4,
      },
    } as MessageEvent);
    expect(onBatchEndSendFailed).toHaveBeenCalledTimes(1);
    expect(onBatchEndSendFailed).toHaveBeenCalledWith(10, 4);
  });

  it('ws_session_ready で接続識別子 wsConnIdRef と接続主体 wsAuthIdentityRef を更新し切断時にリセットする', () => {
    const wsConnIdRef = { current: null as number | null };
    const wsAuthIdentityRef = { current: null as { wsGen: number; userId: number | null; logoutId: string | null } | null };
    const { deps } = makeDeps({ wsGenRef: { current: 2 }, wsConnIdRef, wsAuthIdentityRef });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    handler({
      data: {
        type: 'serverEvent',
        wsGen: 2,
        event: { type: 'ws_session_ready', conn_id: 505, user_id: 7, logout_id: 'sess-7' },
      },
    } as MessageEvent);
    expect(wsConnIdRef.current).toBe(505);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 2, userId: 7, logoutId: 'sess-7' });

    handler({
      data: { type: 'wsStatus', connected: false, wsGen: 2 },
    } as MessageEvent);
    expect(wsConnIdRef.current).toBeNull();
    expect(wsAuthIdentityRef.current).toBeNull();
  });

  it('ws_session_ready の本人・セッションが画面と不一致なら boardSyncedRef を開かず再同期を要求する', () => {
    const wsConnIdRef = { current: null as number | null };
    const wsSessionIdentityRef = { current: null };
    const boardSyncedRef = { current: true };
    const scheduleUserRefresh = vi.fn();
    const rejectAllBatchWaiters = vi.fn();
    const { deps } = makeDeps({
      wsGenRef: { current: 2 },
      wsConnIdRef,
      wsSessionIdentityRef,
      boardSyncedRef,
      userInitializedRef: { current: true },
      scheduleUserRefresh,
      rejectAllBatchWaitersRef: { current: rejectAllBatchWaiters },
      stateRef: {
        current: {
          user: { id: 1, logout_id: 'sess-a', faction_id: 7 } as any,
          season: { season_id: 1 } as any,
          factions: [],
          diplomacy: {} as any,
          boardWidth: 4,
          boardHeight: 4,
        } as any,
      },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 再接続確立で即座に boardSyncedRef を閉じる
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 2, wsConnSeq: 3 },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    scheduleUserRefresh.mockClear();

    // 同勢力でも別ユーザー・別セッションなら不一致として boardSyncedRef を開かず再同期を要求する
    handler({
      data: {
        type: 'serverEvent',
        wsGen: 2,
        wsConnSeq: 3,
        event: { type: 'ws_session_ready', conn_id: 600, user_id: 2, logout_id: 'sess-b' },
      },
    } as MessageEvent);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(rejectAllBatchWaiters).toHaveBeenCalledTimes(1);

    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 2 },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);

    // 画面側がユーザー2・sess-b に同期された後は boardSyncStatus(synced: true) で操作可能になる
    deps.params.stateRef.current.user = { id: 2, logout_id: 'sess-b', faction_id: 7 } as any;
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 2 },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(true);
  });

  it.each([true, false])(
    '先着HTTP版12の包囲経過はWS版11・版12の差分で保持され、版13の所有者変化で削除される (sabEnabled=%s)',
    async (sabEnabled) => {
      const { deps, buffers, logicPostMessage } = makeDeps();
      (deps.renderer as unknown as { uploadFullBoard: ReturnType<typeof vi.fn> }).uploadFullBoard =
        vi.fn();
      buffers.sabEnabled = sabEnabled;
      const cellIdx = 5; // (1, 1) on 4x4
      buffers.rawCells[cellIdx * CELL_BYTES] = 1;
      buffers.rawCells[cellIdx * CELL_BYTES + 4] = 2;

      const encSync = createEncirclementSyncController({
        encirclementTicksMapRef: deps.params.encirclementTicksMapRef,
        logicWorkerRef: deps.params.logicWorkerRef,
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: deps.params.scheduleMultiSelectPlanRef,
        unmountedRef: { current: false },
      });
      deps.noteEncirclementSnapshotVersion = encSync.noteSnapshotBoardVersion;
      deps.noteEncirclementDiffVersion = encSync.noteDiffBoardVersion;
      deps.shouldSkipEncirclementPruning = encSync.shouldSkipEncirclementPruning;
      deps.resetEncirclementAdoptedBoardVersion = encSync.resetAdoptedBoardVersion;

      const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          board_version: 12,
          cells: [[cellIdx, 2, 4]],
        }),
      } as unknown as Response);

      try {
        await encSync.refreshEncirclementTicks();
        expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
          ownerFactionId: 2,
          ticks: 4,
        });
        expect(logicPostMessage).toHaveBeenLastCalledWith({
          type: 'setEncirclementTicks',
          cells: [[cellIdx, 2, 4]],
          boardVersion: 12,
        });

        const handler = createNetWorkerMessageHandler(deps, vi.fn());
        const sendCellOwnerDiff = (boardVersion: number, ownerFid: number, writtenSeq: number) => {
          logicPostMessage.mockClear();
          if (sabEnabled) {
            const dirtyCells = new ArrayBuffer(12);
            const dv = new DataView(dirtyCells);
            dv.setUint16(0, 1, true);
            dv.setUint16(2, 1, true);
            const u8 = new Uint8Array(dirtyCells);
            u8[4] = 1;
            u8[8] = ownerFid & 0xff;
            u8[9] = (ownerFid >> 8) & 0xff;
            handler({
              data: {
                type: 'dirtyRect',
                bufferGen: 1,
                boardWidth: 4,
                boardHeight: 4,
                boardVersion,
                minX: 1,
                minY: 1,
                maxX: 1,
                maxY: 1,
                dirtyCells,
                writtenSeq,
                encirclementInvalidatedCells: [cellIdx],
              },
            } as MessageEvent);
          } else {
            const patchBytes = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
            const dv = new DataView(patchBytes);
            dv.setUint16(0, 1, true);
            dv.setUint16(2, 1, true);
            const u8 = new Uint8Array(patchBytes);
            u8[4] = 1;
            u8[8] = ownerFid & 0xff;
            u8[9] = (ownerFid >> 8) & 0xff;
            handler({
              data: {
                type: 'dirtyRectFallback',
                bufferGen: 1,
                boardWidth: 4,
                boardHeight: 4,
                boardVersion,
                minX: 1,
                minY: 1,
                maxX: 1,
                maxY: 1,
                count: 1,
                patchBytes,
              },
            } as MessageEvent);
          }
        };

        // 1. WS版11（所有B=3）: 盤面は更新しつつ、採用HTTP版12の包囲経過は保持し Logic Worker にも抑止を渡す
        sendCellOwnerDiff(11, 3, 2);
        expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
          ownerFactionId: 2,
          ticks: 4,
        });
        expect(logicPostMessage).toHaveBeenCalledWith(
          expect.objectContaining({
            type: sabEnabled ? 'patchSabDirty' : 'patchFallback',
            boardVersion: 11,
            preserveEncirclementTicks: true,
          }),
          expect.anything()
        );
        if (!sabEnabled) {
          expect(buffers.rawCells[cellIdx * CELL_BYTES + 4]).toBe(3);
        }

        // SAB 大差分（dirtyCells 省略）でも版11なら全破棄を抑止する
        if (sabEnabled) {
          logicPostMessage.mockClear();
          handler({
            data: {
              type: 'dirtyRect',
              bufferGen: 1,
              boardWidth: 4,
              boardHeight: 4,
              boardVersion: 11,
              minX: 0,
              minY: 0,
              maxX: 3,
              maxY: 3,
            },
          } as MessageEvent);
          expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
            ownerFactionId: 2,
            ticks: 4,
          });
          expect(logicPostMessage).toHaveBeenCalledWith(
            expect.objectContaining({
              type: 'patchSabDirty',
              boardVersion: 11,
              preserveEncirclementTicks: true,
            }),
            expect.anything()
          );
        }

        // 2. WS版12（所有A=2）: 依然として包囲経過を保持する
        sendCellOwnerDiff(12, 2, 4);
        expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
          ownerFactionId: 2,
          ticks: 4,
        });
        expect(logicPostMessage).toHaveBeenCalledWith(
          expect.objectContaining({
            type: sabEnabled ? 'patchSabDirty' : 'patchFallback',
            boardVersion: 12,
            preserveEncirclementTicks: true,
          }),
          expect.anything()
        );

        // 3. WS版13（所有B=3）: 採用版12より新しいため包囲経過を削除する
        sendCellOwnerDiff(13, 3, 6);
        expect(deps.params.encirclementTicksMapRef.current.has(cellIdx)).toBe(false);
        const lastLogicMsg = logicPostMessage.mock.calls[0]?.[0] as {
          boardVersion?: number;
          preserveEncirclementTicks?: boolean;
        };
        expect(lastLogicMsg?.boardVersion).toBe(13);
        expect(lastLogicMsg?.preserveEncirclementTicks).toBeUndefined();
      } finally {
        fetchSpy.mockRestore();
      }
    }
  );

  it.each([true, false])(
    '遅い包囲HTTP応答が取得中の所有者変更→復帰で解除済みのカウントを上書きしない (sabEnabled=%s)',
    async (sabEnabled) => {
      const { deps, buffers, logicPostMessage } = makeDeps();
      (deps.renderer as unknown as { uploadFullBoard: ReturnType<typeof vi.fn> }).uploadFullBoard =
        vi.fn();
      buffers.sabEnabled = sabEnabled;
      const cellIdx = 5; // (1, 1) on 4x4
      const otherIdx = 6; // (2, 1) on 4x4
      // 初期状態: cellIdx は勢力2の陸地非中核
      buffers.rawCells[cellIdx * CELL_BYTES] = 1;
      buffers.rawCells[cellIdx * CELL_BYTES + 4] = 2;
      deps.params.encirclementTicksMapRef.current = new Map([
        [cellIdx, { ownerFactionId: 2, ticks: 3 }],
        [otherIdx, { ownerFactionId: 5, ticks: 2 }],
      ]);

      const encSync = createEncirclementSyncController({
        encirclementTicksMapRef: deps.params.encirclementTicksMapRef,
        logicWorkerRef: deps.params.logicWorkerRef,
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: deps.params.scheduleMultiSelectPlanRef,
        unmountedRef: { current: false },
      });
      deps.noteEncirclementSnapshotVersion = encSync.noteSnapshotBoardVersion;
      deps.noteEncirclementDiffVersion = encSync.noteDiffBoardVersion;

      let resolveFetch!: (res: Response) => void;
      const fetchSpy = vi
        .spyOn(globalThis, 'fetch')
        .mockImplementationOnce(
          () =>
            new Promise<Response>((resolve) => {
              resolveFetch = resolve;
            })
        );

      try {
        const refreshPromise = encSync.refreshEncirclementTicks();
        const handler = createNetWorkerMessageHandler(deps, vi.fn());

        const sendCellOwnerDiff = (boardVersion: number, ownerFid: number, writtenSeq: number) => {
          if (sabEnabled) {
            const dirtyCells = new ArrayBuffer(12);
            const dv = new DataView(dirtyCells);
            dv.setUint16(0, 1, true);
            dv.setUint16(2, 1, true);
            const u8 = new Uint8Array(dirtyCells);
            u8[4] = 1; // land
            u8[8] = ownerFid & 0xff;
            u8[9] = (ownerFid >> 8) & 0xff;
            handler({
              data: {
                type: 'dirtyRect',
                bufferGen: 1,
                boardWidth: 4,
                boardHeight: 4,
                boardVersion,
                minX: 1,
                minY: 1,
                maxX: 1,
                maxY: 1,
                dirtyCells,
                writtenSeq,
                encirclementInvalidatedCells: [cellIdx],
              },
            } as MessageEvent);
          } else {
            const patchBytes = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
            const dv = new DataView(patchBytes);
            dv.setUint16(0, 1, true);
            dv.setUint16(2, 1, true);
            const u8 = new Uint8Array(patchBytes);
            u8[4] = 1; // land
            u8[8] = ownerFid & 0xff;
            u8[9] = (ownerFid >> 8) & 0xff;
            handler({
              data: {
                type: 'dirtyRectFallback',
                bufferGen: 1,
                boardWidth: 4,
                boardHeight: 4,
                boardVersion,
                minX: 1,
                minY: 1,
                maxX: 1,
                maxY: 1,
                count: 1,
                patchBytes,
              },
            } as MessageEvent);
          }
        };

        // 取得中に所有者が 2 -> 3 -> 2 と変わって元に戻る
        sendCellOwnerDiff(11, 3, 2);
        expect(deps.params.encirclementTicksMapRef.current.has(cellIdx)).toBe(false);
        sendCellOwnerDiff(12, 2, 4);
        expect(deps.params.encirclementTicksMapRef.current.has(cellIdx)).toBe(false);

        // 古い世代 (board_version=10) の遅いHTTP応答が到着
        resolveFetch({
          ok: true,
          json: async () => ({
            board_version: 10,
            cells: [
              [cellIdx, 2, 3],
              [otherIdx, 5, 2],
            ],
          }),
        } as unknown as Response);
        await refreshPromise;

        // 解除済み cellIdx は復活せず、無関係な otherIdx だけ反映されること
        expect(deps.params.encirclementTicksMapRef.current.has(cellIdx)).toBe(false);
        expect(deps.params.encirclementTicksMapRef.current.get(otherIdx)).toEqual({
          ownerFactionId: 5,
          ticks: 2,
        });
        expect(logicPostMessage).toHaveBeenCalledWith({
          type: 'setEncirclementTicks',
          cells: [[otherIdx, 5, 2]],
          boardVersion: 10,
        });
      } finally {
        fetchSpy.mockRestore();
      }
    }
  );

  it.each([true, false])(
    'DB復元後の自動再接続で版が下がった場合に新物理接続の初回フル盤面を基準へ更新し、旧HTTP応答の遅着と同一接続内の旧応答を除外する (sabEnabled=%s)',
    async (sabEnabled) => {
      const { deps, buffers, logicPostMessage } = makeDeps({
        labelFailRetryCountRef: { current: 0 },
        boardLabelVersionRef: { current: 0 },
        labelRecomputeInFlightRef: { current: false },
        labelGenRef: { current: 0 },
        setBoardLoaded: vi.fn(),
        refreshActiveInspectRef: { current: vi.fn() },
      } as Partial<NetWorkerHandlerDeps['params']>);
      (deps.renderer as unknown as { uploadFullBoard: ReturnType<typeof vi.fn> }).uploadFullBoard =
        vi.fn();
      deps.clearScheduledLabelRecompute = vi.fn();
      deps.clearLabelFailRetry = vi.fn();
      deps.labelsStaleRef = { current: false };
      deps.inFlightLabelBoardVersionRef = { current: 0 };
      deps.initialUrlFocusedRef = { current: true };
      deps.scheduleJitteredEncirclementTicksRefresh = vi.fn();
      buffers.sabEnabled = sabEnabled;
      const cellIdx = 5;
      const otherIdx = 6;

      const encSync = createEncirclementSyncController({
        encirclementTicksMapRef: deps.params.encirclementTicksMapRef,
        logicWorkerRef: deps.params.logicWorkerRef,
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: deps.params.scheduleMultiSelectPlanRef,
        unmountedRef: { current: false },
      });
      deps.noteEncirclementSnapshotVersion = encSync.noteSnapshotBoardVersion;
      deps.noteEncirclementDiffVersion = encSync.noteDiffBoardVersion;

      const handler = createNetWorkerMessageHandler(deps, vi.fn());
      const sendSnapshotReady = (boardVersion: number, wsConnSeq: number) => {
        if (sabEnabled) {
          handler({
            data: {
              type: 'snapshotReady',
              bufferGen: 1,
              boardWidth: 4,
              boardHeight: 4,
              boardVersion,
              wsConnSeq,
            },
          } as MessageEvent);
        } else {
          const rawBytes = new ArrayBuffer(4 * 4 * CELL_BYTES);
          const gpuBytes = new ArrayBuffer(4 * 4 * 4);
          handler({
            data: {
              type: 'snapshotReady',
              bufferGen: 1,
              boardWidth: 4,
              boardHeight: 4,
              boardVersion,
              wsConnSeq,
              rawBytes,
              gpuBytes,
              assimilationRequiredTicks: 10,
              maxLayers: 10,
            },
          } as MessageEvent);
        }
      };

      // 1) 旧物理接続 (wsConnSeq=1) で高バージョン (500) とセル無効化 (505) を記録
      sendSnapshotReady(500, 1);
      encSync.noteDiffBoardVersion(505, [cellIdx], false);

      let resolveOldFetch!: (res: Response) => void;
      const fetchSpy = vi
        .spyOn(globalThis, 'fetch')
        .mockImplementationOnce(
          () =>
            new Promise<Response>((resolve) => {
              resolveOldFetch = resolve;
            })
        )
        .mockResolvedValueOnce({
          ok: true,
          json: async () => ({
            board_version: 100,
            cells: [
              [cellIdx, 2, 4],
              [otherIdx, 5, 2],
            ],
          }),
        } as unknown as Response)
        .mockResolvedValueOnce({
          ok: true,
          json: async () => ({
            board_version: 104,
            cells: [[cellIdx, 2, 9]],
          }),
        } as unknown as Response);

      try {
        // 旧接続の HTTP 要求を開始（未完了）
        const oldFetchPromise = encSync.refreshEncirclementTicks();

        // 2) DB 復元後の自動再接続（同一 wsGen・新物理接続 wsConnSeq=2）で版が 100 に下がった初回フル盤面を受理
        sendSnapshotReady(100, 2);

        // 3) 旧接続の遅着 HTTP 応答（board_version=505）が到着しても gen 失効で破棄される
        resolveOldFetch({
          ok: true,
          json: async () => ({
            board_version: 505,
            cells: [[cellIdx, 2, 7]],
          }),
        } as unknown as Response);
        await oldFetchPromise;
        expect(deps.params.encirclementTicksMapRef.current.size).toBe(0);

        // 4) 新接続での HTTP 応答（board_version=100 < 旧500）は新基準 100 以上のため受理され、旧セル版(505)にも弾かれない
        await encSync.refreshEncirclementTicks();
        expect(deps.params.encirclementTicksMapRef.current.get(cellIdx)).toEqual({
          ownerFactionId: 2,
          ticks: 4,
        });
        expect(deps.params.encirclementTicksMapRef.current.get(otherIdx)).toEqual({
          ownerFactionId: 5,
          ticks: 2,
        });
        expect(logicPostMessage).toHaveBeenCalledWith({
          type: 'setEncirclementTicks',
          cells: [
            [cellIdx, 2, 4],
            [otherIdx, 5, 2],
          ],
          boardVersion: 100,
        });

        // 5) 同一物理接続 (wsConnSeq=2) 内でさらに版が進んだ (105) 後の古い応答 (104) は従来通り除外される
        sendSnapshotReady(105, 2);
        await encSync.refreshEncirclementTicks();
        expect(deps.params.encirclementTicksMapRef.current.size).toBe(0);
      } finally {
        fetchSpy.mockRestore();
      }
    }
  );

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

  it('WS購読前の初期HTTP取得だけでは完了扱いにせず、初回tickSync後に一度同期し購読後発行済みだけ再利用する', () => {
    const wsSubscribedKeyRef = { current: null as string | null };
    const lastRefreshStartedSubscribedKeyRef = { current: null as string | null };
    const scheduleJitteredMetadataRefresh = vi.fn();
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsSubscribedKeyRef,
      lastRefreshStartedSubscribedKeyRef,
      inFlightRefreshRef: { current: null },
      lastRefreshAtRef: { current: Date.now() },
      knownSeasonIdRef: { current: 1 },
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: true },
      receivedInitialTickSyncWsGenRef: { current: null },
      userInitializedRef: { current: true },
      updateSeasonState: vi.fn(),
      hydrateNotificationsIfReady: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      scheduleJitteredMetadataRefresh,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. WS購読前の初期HTTP取得が直前に成功していても、初回 tickSync で再同期を予約する
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 1,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBe('1:1');
    expect(scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);

    // 2. 購読開始後に発行済み (1:1) かつ直近5秒以内なら初回同期で再利用する
    scheduleJitteredMetadataRefresh.mockClear();
    wsSubscribedKeyRef.current = null;
    lastRefreshStartedSubscribedKeyRef.current = '1:1';
    deps.params.lastRefreshAtRef.current = Date.now();
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 1,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(scheduleJitteredMetadataRefresh).not.toHaveBeenCalled();

    // 3. 新しい物理接続 (1:2) に切り替わったら旧接続の取得を再利用せず再同期する
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 1, wsConnSeq: 2 },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBeNull();
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 2,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBe('1:2');
    expect(scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);
  });

  it('ゲスト閲覧では順位モーダル非表示中の他者塗りで勢力一覧を取得せず、順位表示中の領土所有者変更でのみ間引き再取得する', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: null as string | null };
    const { deps } = makeDeps({
      modalRef,
      scheduleListFactions,
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: null,
          factions: [{ id: 1, name: '勢力A', color_id: 1, territory_count: 1, initial_core_used: 1 }] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 非表示中: ゲストなので勢力一覧を毎回は取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 順位表示中: 所有者変更なし (layers のみ変化) では取得しない
    modalRef.current = 'ranking';
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: false,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 順位表示中: 領土所有者変更ありで間引き再取得する
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
  });

  it('保護国タブ表示中は第三国同士の領土所有者変更でも勢力一覧を間引き再取得し、非表示時・所有者不変時は取得しない', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: 'faction' as string | null };
    const protectorateTabOpenRef = { current: false };
    const { deps } = makeDeps({
      modalRef,
      protectorateTabOpenRef,
      scheduleListFactions,
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: { faction_id: 1 },
          factions: [
            { id: 1, name: '自国', color_id: 1, territory_count: 10, initial_core_used: 5 },
            { id: 3, name: '第三国A', color_id: 3, territory_count: 12, initial_core_used: 5 },
            { id: 4, name: '第三国B', color_id: 4, territory_count: 8, initial_core_used: 5 },
          ] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 勢力モーダルの別タブ表示中: 自国以外の第三国同士の変更では取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 保護国タブ表示中: 所有者変更なしでは取得しない
    protectorateTabOpenRef.current = true;
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: false,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 保護国タブ表示中: 第三国同士の領土所有者変更で間引き再取得（fast=false でまとめる）
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
    expect(scheduleListFactions).toHaveBeenCalledWith();
  });

  it('自勢力の初期中核枠が0でも支援先の枠が残っている盤面差分では勢力一覧を再取得し、無関係勢力や枠0同盟国では連発しない', () => {
    const scheduleListFactions = vi.fn();
    const state = {
      boardWidth: 4,
      boardHeight: 4,
      user: { faction_id: 1 },
      multiSupport: true,
      factions: [
        { id: 1, name: 'A', color_id: 1, territory_count: 1, initial_core_used: 5 },
        { id: 2, name: 'B', color_id: 2, territory_count: 1, initial_core_used: 4 },
        { id: 3, name: 'C', color_id: 3, territory_count: 1, initial_core_used: 0 },
      ] as never,
      diplomacy: {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [{ id: 10, members: [1, 2] }],
        alliance_invites: [],
      },
      season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
    };
    const { deps } = makeDeps({
      modalRef: { current: null },
      scheduleListFactions,
      stateRef: { current: state } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 無関係な勢力 C の差分では再取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 支援先 B (枠残り 1) の差分では再取得する
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);

    // 同期後に B の枠も 0 になれば、以後の B の差分では再取得しない
    state.factions = [
      { id: 1, name: 'A', color_id: 1, territory_count: 1, initial_core_used: 5 },
      { id: 2, name: 'B', color_id: 2, territory_count: 1, initial_core_used: 5 },
      { id: 3, name: 'C', color_id: 3, territory_count: 1, initial_core_used: 0 },
    ] as never;
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
  });

  it('非中核喪失では追加GETを行わず、中核獲得・上限超過・ランキング表示・非SABで適切に再取得する', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: null as string | null };
    const state = {
      boardWidth: 4,
      boardHeight: 4,
      user: { faction_id: 1 },
      multiSupport: true,
      factions: [
        { id: 1, name: 'A', color_id: 1, territory_count: 2, initial_core_used: 4 },
        { id: 2, name: 'B', color_id: 2, territory_count: 2, initial_core_used: 4 },
      ] as never,
      diplomacy: {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [{ id: 10, members: [1, 2] }],
        alliance_invites: [],
      },
      season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
    };
    const { deps } = makeDeps({
      modalRef: modalRef as never,
      scheduleListFactions,
      stateRef: { current: state } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 非中核喪失: changedFactionIds に自勢力・同盟が入っても coreQuotaFactionIds が空なら GET なし
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1, 2],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 実際の枠 1->0 や中核復活からの連鎖昇格: coreQuotaFactionIds=[2] で再取得
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
        coreQuotaFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);

    // 上限超過 (null) は安全側で再取得
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3],
        coreQuotaFactionIds: null,
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(2);

    // 非SAB (dirtyRectFallback) でも非中核喪失は追加GETなし
    handler({
      data: {
        type: 'dirtyRectFallback',
        wsGen: 3,
        boardWidth: 4,
        boardHeight: 4,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        count: 1,
        patchBytes: new ArrayBuffer(16),
        hasFactionChange: true,
        changedFactionIds: [1],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(2);

    // ランキング表示中は非中核喪失でも更新を維持
    modalRef.current = 'ranking';
    handler({
      data: {
        type: 'dirtyRectFallback',
        wsGen: 3,
        boardWidth: 4,
        boardHeight: 4,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        count: 1,
        patchBytes: new ArrayBuffer(16),
        hasFactionChange: true,
        changedFactionIds: [1],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(3);
  });

  it('他タブAの集約待ち旧通知より先に自タブBの後発操作が成功しても巻き戻らず、確定版逆転や版なし応答も安全に処理する', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      userInitializedRef: { current: true },
      requestOverlayRedrawRef: { current: vi.fn() },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: { id: 1, logout_id: 'sess-1', faction_id: 1, ap: 50 },
          factions: [{ id: 1, name: '勢力A', color_id: 1, territory_count: 1, initial_core_used: 1 }] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const processServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    // 1. タブBの後発操作が ap_version=2 (ap=48) で先に成功
    deps.params.sentActionQueueRef.current.push({
      id: 1, x: 1, y: 1, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 48, targetFaction: 0, costAp: 1, wsGen: 3, apVersion: 2 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(48);

    // 2. タブAの集約待ち旧通知 ap_version=1 (ap=49) が後から到着 -> 無視され 49 に巻き戻らない
    syncUserAp.mockClear();
    handler({
      data: { type: 'serverEvent', event: { type: 'ap_synced', ap: 49, ap_version: 1 }, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 3. 確定後の通知保存待ちで応答順が逆転: 先に ap_synced(v5, ap=45) が届き、後から旧 actionResult(v4, ap=47) が到着 -> 47 で上書きしない
    handler({
      data: { type: 'serverEvent', event: { type: 'ap_synced', ap: 45, ap_version: 5 }, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(45);
    syncUserAp.mockClear();

    deps.params.sentActionQueueRef.current.push({
      id: 2, x: 2, y: 2, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 47, targetFaction: 0, costAp: 1, wsGen: 3, apVersion: 4 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 4. 互換性: 版なしの actionResult が届き順序不明な場合は上書きせず /me 再照合へ寄せる
    scheduleUserRefresh.mockClear();
    deps.params.sentActionQueueRef.current.push({
      id: 3, x: 3, y: 3, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 46, targetFaction: 0, costAp: 1, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('conn_idのみの旧ws_session_readyと明示的ゲストnull・本当のセッション交替を区別する', () => {
    const addToast = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const wsAuthIdentityRef = { current: null as { wsGen: number; userId: number | null; logoutId: string | null; unverifiedLegacy?: boolean } | null };
    const wsSessionIdentityRef = { current: null as { wsGen: number; wsConnSeq: number | null; userId: number | null; logoutId: string | null } | null };
    const boardSyncedRef = { current: false };
    const boardSyncConnSeqRef = { current: null as number | null };
    const stateRef = {
      current: {
        user: { id: 1, logout_id: 'sess-1', faction_id: 2, permissions: {} } as { id: number; logout_id?: string; faction_id: number; permissions: Record<string, boolean> } | null,
        season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
      },
    };
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsAuthIdentityRef,
      wsSessionIdentityRef,
      boardSyncedRef,
      boardSyncConnSeqRef,
      userInitializedRef: { current: true },
      addToast,
      scheduleUserRefresh,
      stateRef: stateRef as never,
    });
    const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

    // 1. conn_id のみの旧応答 + ログイン済み画面 -> unverifiedLegacy として操作不可を維持し /me 再照合ループを起こさず互換性案内を出す
    handler({
      data: { type: 'serverEvent', event: { type: 'ws_session_ready', conn_id: 10 }, wsGen: 1, wsConnSeq: 1 },
    } as MessageEvent);
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 },
    } as MessageEvent);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null, unverifiedLegacy: true });
    expect(wsSessionIdentityRef.current).toBeNull();
    expect(boardSyncedRef.current).toBe(false);
    expect(scheduleUserRefresh).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('互換性'), 'error');

    // 2. 現行ゲスト (user_id: null, logout_id: null) + ゲスト画面 -> 正常に操作同期できる
    stateRef.current.user = null;
    addToast.mockClear();
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ws_session_ready', conn_id: 11, user_id: null, logout_id: null },
        wsGen: 1,
        wsConnSeq: 2,
      },
    } as MessageEvent);
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 2 },
    } as MessageEvent);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null });
    expect(boardSyncedRef.current).toBe(true);
    expect(scheduleUserRefresh).not.toHaveBeenCalled();
    expect(addToast).not.toHaveBeenCalled();

    // 3. 本当のセッション交替 (ゲスト画面にログイン済み WS が来た) -> 操作停止して /me 再照合を予約
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ws_session_ready', conn_id: 12, user_id: 9, logout_id: 'sess-9' },
        wsGen: 1,
        wsConnSeq: 3,
      },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('本人未確定のまま session_revoked を受信したら wsAuthIdentityRef/wsSessionIdentityRef を揃え、旧 /me と保留イベントを無効化して /me を再取得する', () => {
    const wsAuthIdentityRef = {
      current: { wsGen: 1, userId: 7, logoutId: 'sess-old' } as {
        wsGen: number;
        userId: number | null;
        logoutId: string | null;
        unverifiedLegacy?: boolean;
      } | null,
    };
    const wsSessionIdentityRef = {
      current: { wsGen: 1, wsConnSeq: 1, userId: 7, logoutId: 'sess-old' } as {
        wsGen: number;
        wsConnSeq: number | null;
        userId: number | null;
        logoutId: string | null;
      } | null,
    };
    const userGenRef = { current: 1 };
    const pendingUserEventsRef = {
      current: [{ event: { type: 'ap_granted', amount: 10 }, wsGen: 1, queuedAtMs: 1 }] as unknown[],
    };
    const scheduleUserRefresh = vi.fn();
    const resetPrivateStateOnAuthLoss = vi.fn();
    const stateRef = {
      current: {
        boardWidth: 4,
        boardHeight: 4,
        user: null,
        season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
      },
    };
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsAuthIdentityRef,
      wsSessionIdentityRef,
      userGenRef,
      pendingUserEventsRef: pendingUserEventsRef as never,
      userInitializedRef: { current: false },
      scheduleUserRefresh,
      resetPrivateStateOnAuthLoss,
      requestOverlayRedrawRef: { current: vi.fn() },
      stateRef: stateRef as never,
    });
    const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'session_revoked' },
        wsGen: 1,
        wsConnSeq: 1,
      },
    } as MessageEvent);

    // WS 側の本人参照が両方ゲストへ揃い、旧 /me 世代と保留イベントが無効化され、最新 /me 再取得が予約される
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null });
    expect(wsSessionIdentityRef.current).toEqual({
      wsGen: 1,
      wsConnSeq: 1,
      userId: null,
      logoutId: null,
    });
    expect(userGenRef.current).toBe(2);
    expect(pendingUserEventsRef.current).toEqual([]);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(resetPrivateStateOnAuthLoss).not.toHaveBeenCalled();
  });

  it('同一Tickで滅亡→包囲陥落の順に届いた本人へ被害側の -N 演出を出し、別ユーザー・別Tick・セッション切替では旧所属を流用しない', () => {
    const siegeFxListRef = { current: [] as Array<{ label?: string; isVictim?: boolean }> };
    const { deps } = makeDeps({
      siegeFxListRef: siegeFxListRef as never,
      factionMapRef: { current: new Map([[1, { id: 1, name: '包囲国', color_id: 4 }]]) } as never,
    });
    const params = deps.params;
    params.stateRef.current = {
      ...params.stateRef.current,
      boardWidth: 32,
      boardHeight: 32,
      user: {
        id: 2,
        logout_id: 'sess-a',
        faction_id: 2,
        ap: 10,
        permissions: {
          is_leader: true,
          is_vice_leader: false,
          can_declare_war: true,
          can_ceasefire: true,
          can_recolor: true,
        },
      } as never,
      season: { season_id: 7, game_rules: { initial_core_quota: 500 } } as never,
      diplomacy: { wars: [], ceasefire_proposals: [], truces: [], cession_proposals: [] },
    };
    const extraDeps = {
      ...deps,
      renderer: {
        ...deps.renderer,
        getCssSize: () => ({ width: 400, height: 300 }),
        camera: { cx: 10, cy: 10, zoom: 10 },
      },
      params: {
        ...params,
        markActionNotificationsRead: vi.fn(),
        setUser: vi.fn(),
        setDiplomacy: vi.fn(),
        setFactions: vi.fn(),
        setPinnedFactionId: vi.fn(),
        setFactionRefreshSeq: vi.fn(),
        scheduleUserRefresh: vi.fn(),
        scheduleListFactions: vi.fn(),
        scheduleJitteredMetadataRefresh: vi.fn(),
        scheduleJitteredDiplomacyRefresh: vi.fn(),
        pushNotification: vi.fn(),
        clearToasts: vi.fn(),
        resetPrivateStateOnAuthLoss: vi.fn(),
        setHighlightedLogArea: vi.fn(),
        requestOverlayRedrawRef: { current: vi.fn() },
        replayContextRef: { current: null },
        listFactionsGenRef: { current: 0 },
        diplomacyGenRef: { current: 0 },
        setCessionPreview: vi.fn(),
        setCessionConfirm: vi.fn(),
        cessionPreviewRef: { current: null },
        factionRoleVersionRef: { current: 0 },
        recentSelfAcceptedCeasefireRef: { current: [] },
        resolvedJoinReqSeqRef: { current: new Map() },
        joinPermRevokedSeqRef: { current: 0 },
        notifSeqRef: { current: 0 },
        appliedDiplomacySeqRef: { current: 0 },
      },
    } as unknown as NetWorkerHandlerDeps;

    const dispatch = createServerEventDispatcher(extraDeps);

    // 1. 滅亡イベントで本人の faction_id が 0 へクリアされる
    dispatch({
      type: 'faction_extinct',
      tick_number: 5,
      faction_id: 2,
      faction_name: '被包囲国',
      reason: 'no_territory',
      destroyed_by_faction_id: 1,
      destroyed_by_faction_name: '包囲国',
    });
    expect(params.stateRef.current.user?.faction_id).toBe(0);

    // 2. 同一Tick(5)・同一ユーザー・同一セッションで包囲陥落が届く -> 被害側 -N
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 5,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 2,
          cells: [
            [10, 10],
            [11, 10],
          ],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(true);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落 -2');

    // 3. 別Tick(6) では旧所属を流用しない
    siegeFxListRef.current = [];
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 6,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(false);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落! +1');

    // 4. セッション切替後(logout_id 変更) は同一Tick(5) でも旧所属を流用しない
    params.stateRef.current = {
      ...params.stateRef.current,
      user: { ...params.stateRef.current.user!, faction_id: 2, logout_id: 'sess-b' },
    };
    dispatch({
      type: 'faction_extinct',
      tick_number: 5,
      faction_id: 2,
      faction_name: '被包囲国',
      reason: 'no_territory',
    });
    params.stateRef.current = {
      ...params.stateRef.current,
      user: { ...params.stateRef.current.user!, logout_id: 'sess-c' },
    };
    siegeFxListRef.current = [];
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 5,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(false);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落! +1');
  });

  it('タイムラプス再生中に届いた遅延 encirclement_collapsed は演出を追加せず破棄する', () => {
    const siegeFxListRef = { current: [] as unknown[] };
    const { deps } = makeDeps({
      siegeFxListRef: siegeFxListRef as never,
      timelapseModeRef: { current: true },
      factionMapRef: { current: new Map() } as never,
    });
    const params = deps.params;
    params.stateRef.current = {
      ...params.stateRef.current,
      boardWidth: 32,
      boardHeight: 32,
    };
    const dispatch = createServerEventDispatcher({
      ...deps,
      renderer: {
        ...deps.renderer,
        getCssSize: () => ({ width: 400, height: 300 }),
        camera: { cx: 10, cy: 10, zoom: 10 },
      },
      params: { ...params, setHighlightedLogArea: vi.fn(), requestOverlayRedrawRef: { current: vi.fn() } },
    } as unknown as NetWorkerHandlerDeps);

    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 8,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(0);
  });

  it('STATUS_OK はタイムラプス中・旧表示世代で波紋/AP表示/音を抑制し、FIFOとAP同期を維持する', () => {
    const paintSpy = vi.spyOn(sound, 'playPaintSound').mockImplementation(() => {});
    const recolorSpy = vi.spyOn(sound, 'playRecolorSound').mockImplementation(() => {});
    try {
      const fxListRef = { current: [] as Array<{ x: number; y: number; text: string; color: string; startedAt: number }> };
      const sentActionQueueRef = { current: [] as SentActionItem[] };
      const timelapseModeRef = { current: false };
      const liveViewGenRef = { current: 1 };
      const syncUserAp = vi.fn();
      const { deps } = makeDeps({
        fxListRef,
        sentActionQueueRef,
        timelapseModeRef,
        liveViewGenRef,
        syncUserAp,
      });
      const requestRender = deps.renderer.requestRender as ReturnType<typeof vi.fn>;
      const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

      // 1. ライブ中・同世代の成功応答 → 波紋・音・AP同期すべて実行
      sentActionQueueRef.current.push({
        id: 1,
        x: 1,
        y: 2,
        mode: 0,
        colorId: 1,
        costAp: 5,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 45,
          costAp: 5,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(45);
      expect(fxListRef.current).toHaveLength(1);
      expect(fxListRef.current[0].text).toBe('-5 AP');
      expect(paintSpy).toHaveBeenCalledTimes(1);
      expect(requestRender).toHaveBeenCalledTimes(1);

      // 2. タイムラプス入室 → 遅延成功到着 → FIFO・AP同期のみ、波紋/音/再描画なし
      paintSpy.mockClear();
      recolorSpy.mockClear();
      requestRender.mockClear();
      fxListRef.current.length = 0;
      timelapseModeRef.current = true;
      liveViewGenRef.current = 2;
      sentActionQueueRef.current.push({
        id: 2,
        x: 2,
        y: 2,
        mode: 0,
        colorId: 1,
        costAp: 4,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 4,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(0);
      expect(paintSpy).not.toHaveBeenCalled();
      expect(recolorSpy).not.toHaveBeenCalled();
      expect(requestRender).not.toHaveBeenCalled();

      // 3. ライブ復帰 → 旧世代(liveViewGen=1)の遅延成功 → FIFO・AP同期のみ、波紋/音/再描画なし
      timelapseModeRef.current = false;
      sentActionQueueRef.current.push({
        id: 3,
        x: 3,
        y: 2,
        mode: 1,
        colorId: 2,
        costAp: 0,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 0,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(0);
      expect(paintSpy).not.toHaveBeenCalled();
      expect(recolorSpy).not.toHaveBeenCalled();
      expect(requestRender).not.toHaveBeenCalled();

      // 4. ライブ復帰 → 新規世代(liveViewGen=2)の成功 → 波紋・音・再描画・AP同期すべて実行
      sentActionQueueRef.current.push({
        id: 4,
        x: 3,
        y: 3,
        mode: 1,
        colorId: 3,
        costAp: 0,
        costKnown: true,
        liveViewGen: 2,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 0,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(1);
      expect(recolorSpy).toHaveBeenCalledTimes(1);
      expect(requestRender).toHaveBeenCalledTimes(1);
    } finally {
      paintSpy.mockRestore();
      recolorSpy.mockRestore();
    }
  });

  it('自動塗りモーダル表示中は編集中対象Refとの交差で集計更新を判定し、範囲外は無視・取得不能時は安全側で更新する', () => {
    const scheduleSummary = vi.fn();
    const modalTargetsRef = {
      current: {
        rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], // 保存済みA
        cells: [{ x: 30, y: 30 }], // 未保存で追加された離れた対象B
      } as { rects: { x1: number; y1: number; x2: number; y2: number }[]; cells: { x: number; y: number }[] } | null,
    };
    const { deps } = makeDeps({
      scheduleAutoPaintSummaryRefreshRef: { current: scheduleSummary },
      autoPaintModalTargetsRef: modalTargetsRef,
      modalRef: { current: 'autopaint' },
    });
    deps.params.stateRef.current.user = {
      ...deps.params.stateRef.current.user!,
      auto_paint_targets: { rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], cells: [] },
    };
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. 保存済みAと編集中Bの両方の外 → 再集計しない
    handler({
      data: {
        type: 'dirtyRect',
        minX: 10,
        minY: 10,
        maxX: 12,
        maxY: 12,
        dirtyRects: [{ minX: 10, minY: 10, maxX: 12, maxY: 12 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(0);

    // 2. 未保存対象Bだけに重ね塗り差分（hasFactionChange: false）が来た → 再集計する
    handler({
      data: {
        type: 'dirtyRect',
        minX: 30,
        minY: 30,
        maxX: 30,
        maxY: 30,
        dirtyRects: [{ minX: 30, minY: 30, maxX: 30, maxY: 30 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(1);

    // 3. モーダルの現在対象を取得できない場合（null） → 安全側で再集計する
    modalTargetsRef.current = null;
    handler({
      data: {
        type: 'dirtyRect',
        minX: 10,
        minY: 10,
        maxX: 10,
        maxY: 10,
        dirtyRects: [{ minX: 10, minY: 10, maxX: 10, maxY: 10 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(2);
  });

  it('登録後の版付き ap_synced が初回同期より先着しても後着しても確定済み AP を巻き戻さない', () => {
    const syncUserAp = vi.fn();
    const lastServerApSyncVersionRef = { current: 0 };
    const { deps } = makeDeps({
      wsGenRef: { current: 3 },
      userInitializedRef: { current: true },
      sentActionQueueRef: { current: [] },
      apVersionRef: { current: 0 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      requestOverlayRedrawRef: { current: vi.fn() },
      receivedInitialTickSyncWsGenRef: { current: -1 },
      knownSeasonIdRef: { current: 1 },
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: false },
      inFlightRefreshRef: { current: null },
      lastRefreshAtRef: { current: 0 },
      hydrateNotificationsIfReady: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      updateSeasonState: vi.fn(),
      scheduleJitteredMetadataRefresh: vi.fn(),
      modalRef: { current: null },
      syncUserAp,
    });
    deps.lastServerApSyncVersionRef = lastServerApSyncVersionRef;
    const processServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    // 1. 先着: 登録後の更新 (ap=80, ap_version=5) が先に届く
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 80, ap_version: 5 },
        wsGen: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(80);

    // 遅れて届いた初回 ap_synced (ap=90, ap_version=4) および版なし tickSync (ap=100) は無視される
    syncUserAp.mockClear();
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 90, ap_version: 4 },
        wsGen: 3,
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'tickSync',
        phase: 1,
        tickNumber: 1,
        ap: 100,
        nextTickUnix: 0,
        seasonId: 1,
        wsGen: 3,
        wsConnSeq: 1,
      },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 2. 後着: 新しい版 (ap=75, ap_version=6) が後から届くと反映される
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 75, ap_version: 6 },
        wsGen: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(75);
  });
});

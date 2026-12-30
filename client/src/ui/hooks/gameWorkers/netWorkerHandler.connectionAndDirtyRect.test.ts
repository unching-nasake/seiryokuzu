import { restoreSupply } from '../../mapEffects';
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
import {
  createNetWorkerMessageHandler,
  createServerEventDispatcher,
  type NetWorkerHandlerDeps,
} from './netWorkerHandler';
import { makeDeps } from './netWorkerHandler.testHelpers';

describe('netWorkerHandler (connection & dirtyRect)', () => {
  it('一括強化の対応は接続ごとに明示的なtrueだけを信頼し、遅れた旧接続通知を無視する', () => {
    const { deps } = makeDeps({ wsSessionIdentityRef: { current: null } });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const ready = (seq: number, flags = {}) => handler({ data: {
      type: 'serverEvent', wsGen: 3, wsConnSeq: seq,
      event: { type: 'ws_session_ready', conn_id: seq, user_id: 1, logout_id: 's', ...flags },
    } } as MessageEvent);
    const supports = () => deps.params.wsSessionIdentityRef?.current?.bulkReinforce === true;
    ready(1, { bulk_reinforce: true });
    expect(supports()).toBe(true);
    ready(2);
    ready(1, { bulk_reinforce: true });
    expect(supports()).toBe(false);
    ready(3, { bulk_reinforce: 'true' });
    expect(supports()).toBe(false);
    ready(4, { bulk_reinforce: true });
    expect(supports()).toBe(true);
  });

  it.each([
    'alliance_notice',
    'alliance_invited',
    'campaign_notice',
    'protectorate_proposed',
    'protectorate_notice',
  ])(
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

  it('wsStatus の切断・再接続ではトースト通知を出さない', () => {
    vi.useFakeTimers();
    try {
      const addToast = vi.fn();
      const { deps } = makeDeps({
        hasWsConnectedOnceRef: { current: true },
        addToast,
      });
      const handler = createNetWorkerMessageHandler(deps, vi.fn());

      handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
      vi.advanceTimersByTime(5000);
      handler({ data: { type: 'wsStatus', connected: true, wsGen: 3 } } as MessageEvent);
      expect(addToast).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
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

  it('GPU差分が空でも必要な2D表示とミニマップだけを更新する', () => {
    const { deps } = makeDeps();
    Object.assign(deps.renderer, { acceptGpuBatch: vi.fn(() => false),
      camera: { zoom: 20, cx: 1, cy: 1 }, overlayMode: 2,
      getCssSize: () => ({ width: 16, height: 16 }), visibleLayerRevision: 0 });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const dirty = (numeric: number) => handler({ data: { type: 'dirtyRect', minX: 1, minY: 1,
      maxX: 1, maxY: 1, hasFactionChange: false, gpuDirtyRects: [], numeric,
      hasMinimapChange: numeric !== 0 } } as MessageEvent);
    deps.params.labelDirtyRef.current = false;
    dirty(0);
    expect(deps.renderer.requestOverlayFrame).not.toHaveBeenCalled();
    dirty(1);
    expect(deps.renderer.requestOverlayFrame).toHaveBeenCalledOnce();
    expect(deps.params.notifyMinimapListeners).toHaveBeenCalledOnce();
    expect(deps.renderer.uploadDirtyRect).not.toHaveBeenCalled();
    expect(deps.renderer.requestRender).not.toHaveBeenCalled();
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

  it.each([2, 7])('モード%dで全量反映後の旧通知を無視し前方欠落を更新する', mode => {
    const { deps } = makeDeps();
    const buf = deps.params.buffersRef.current!;
    Object.assign(buf, { ctrl: new Int32Array(new SharedArrayBuffer(16)), sabEnabled: true });
    Object.assign(deps.renderer, { camera: { zoom: 20, cx: 1, cy: 1 }, overlayMode: mode,
      getCssSize: () => ({ width: 100, height: 100 }), visibleLayerRevision: 0, visibleDevRevision: 0,
      lastCommittedSabSeq: 20, coversSabUpdate: (_gpu: unknown, _ctrl: unknown, seq: number) => seq <= 20 });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const dirty = (writtenSeq: number) => handler({ data: { type: 'dirtyRect', minX: 0, minY: 0,
      maxX: 1, maxY: 1, writtenSeq, hasFactionChange: false, ownerRects: [[1,1,1,1]], layerRects: [] } } as MessageEvent);
    const count = () => deps.renderer.visibleLayerRevision + deps.renderer.visibleDevRevision;
    for (const seq of [12, 14, 16]) dirty(seq);
    expect(count()).toBe(0);
    dirty(24);
    expect(count()).toBe(1);
  });

  it('画面を挟む更新と層数だけの開発度表示は再生成せず、遠隔の領有変更は全景へ通知する', () => {
    const { deps } = makeDeps();
    Object.assign(deps.renderer, { camera: { zoom: 20, cx: 500, cy: 200 }, overlayMode: 2,
      getCssSize: () => ({ width: 100, height: 100 }), visibleLayerRevision: 0, visibleDevRevision: 0 });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const dirty = (ownerRects: number[][], layerRects: number[][]) =>
      handler({ data: { type: 'dirtyRect', minX: 0, minY: 0, maxX: 3, maxY: 3,
        hasFactionChange: !!ownerRects.length, ownerRects, layerRects } } as MessageEvent);
    const visible = [[500, 200, 500, 200]];
    dirty([[0, 200, 0, 200], [999, 200, 999, 200]], []);
    expect(deps.scheduleLabelRecompute).toHaveBeenCalledOnce();
    expect(deps.renderer.visibleLayerRevision).toBe(0);
    dirty([], visible);
    expect(deps.renderer.visibleLayerRevision).toBe(1);
    Object.assign(deps.renderer, { overlayMode: 7 });
    dirty([], visible);
    expect(deps.renderer.visibleDevRevision).toBe(0);
    dirty(visible, []);
    expect(deps.renderer.visibleDevRevision).toBe(1);
    const compact = (numeric: number) => handler({ data: { type: 'dirtyRect', minX: 0, minY: 0,
      maxX: 999, maxY: 200, numeric: 0, dirtyRects: [
        { minX: 0, minY: 0, maxX: 1, maxY: 1, numeric: 3 },
        { minX: 500, minY: 200, maxX: 500, maxY: 200, numeric },
      ] } } as MessageEvent);
    compact(1);
    expect(deps.renderer.visibleDevRevision).toBe(1);
    compact(3);
    expect(deps.renderer.visibleDevRevision).toBe(2);
    Object.assign(deps.renderer, { overlayMode: 2 });
    compact(1);
    expect(deps.renderer.visibleLayerRevision).toBe(2);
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
      warTargetFactionId: 7, warActorFactionId: 1, warScopeVersion: 1n,
      warDiplomacy: deps.params.stateRef.current.diplomacy,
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

  it.each(['所属変更', '外交更新'])('%s後の遅延ACKは交戦を追加せずFIFOとAPを処理する', (change) => {
    const setDiplomacy = vi.fn();
    const { deps, syncUserAp } = makeDeps({ setDiplomacy, scheduleDiplomacyRefreshNow: vi.fn() });
    const cur = deps.params.stateRef.current;
    deps.params.sentActionQueueRef.current.push({
      id: 11, x: 2, y: 3, mode: 0, colorId: 0, costAp: 5, costKnown: true,
      warTargetFactionId: 7, warActorFactionId: 1, warScopeVersion: 1n, warDiplomacy: cur.diplomacy,
    });
    cur.user = { ...cur.user!, faction_id: change === '所属変更' ? 2 : 1 };
    if (change === '外交更新') cur.diplomacy = { ...cur.diplomacy, wars: [] };
    createNetWorkerMessageHandler(deps, vi.fn())({
      data: { type: 'actionResult', wsGen: 3, status: STATUS_OK, ap: 45, costAp: 5 },
    } as MessageEvent);
    expect(setDiplomacy).not.toHaveBeenCalled();
    expect(deps.params.sentActionQueueRef.current).toHaveLength(0);
    expect(syncUserAp).toHaveBeenCalledWith(45);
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

});

it.each([true, false])('色だけの10差分は包囲取得を予約せず、不明差分は予約する SAB=%s', sab => {
  const { deps, buffers } = makeDeps();
  buffers.sabEnabled = sab;
  Object.assign(deps.params.stateRef.current.season, {
    game_rules: { encirclement_capture_ticks: 0 },
    cost_config: { encirclement_attack_discount_pct: 20 },
  });
  const handler = createNetWorkerMessageHandler(deps, vi.fn());
  const send = (boardVersion: number, recolorOnly?: boolean) => handler({ data: {
    type: sab ? 'dirtyRect' : 'dirtyRectFallback', boardVersion, recolorOnly,
    bufferGen: 1, boardWidth: 4, boardHeight: 4, minX: 0, minY: 0, maxX: 0, maxY: 0,
    writtenSeq: boardVersion * 2, count: 1, encirclementInvalidatedCells: [],
    dirtyCells: new ArrayBuffer(12), patchBytes: new ArrayBuffer(FALLBACK_PATCH_STRIDE),
  }} as MessageEvent);
  for (let i = 1; i <= 10; i++) send(i, true);
  expect(deps.scheduleJitteredEncirclementTicksRefresh).not.toHaveBeenCalled();
  send(11);
  send(12, false);
  expect(deps.scheduleJitteredEncirclementTicksRefresh).toHaveBeenCalledTimes(2);
});

it.each([true, false])('中核化で即座に補給復旧し、領土喪失と重複差分は演出しない SAB=%s', sab => {
  const { deps, buffers } = makeDeps();
  buffers.sabEnabled = sab;
  const cut = new Map([0, 1, 2].map(i => [i, { ownerFactionId: 2, ticks: 3 }]));
  deps.params.supplyCutTicksMapRef = { current: cut };
  const handler = createNetWorkerMessageHandler(deps, vi.fn());
  const stride = sab ? 12 : FALLBACK_PATCH_STRIDE;
  const bytes = new Uint8Array(stride * 2);
  for (let x = 0; x < 2; x++) {
    bytes.set([x, 0, 0, 0, 1, 1, 1, 1, 2 + x, 0, 0, 0], x * stride);
    if (sab) buffers.rawCells.set(bytes.subarray(x * stride + 4, x * stride + 12), x * 8);
  }
  const send = () => handler({ data: {
    type: sab ? 'dirtyRect' : 'dirtyRectFallback', bufferGen: 1, boardWidth: 4, boardHeight: 4,
    minX: 0, minY: 0, maxX: 1, maxY: 0, count: 2, writtenSeq: 2, boardVersion: 2,
    dirtyCells: bytes.buffer.slice(0), patchBytes: bytes.buffer.slice(0),
  }} as MessageEvent);
  send();
  send();
  expect([...cut.keys()]).toEqual([2]);
  expect(deps.params.fxListRef.current).toMatchObject([{ kind: 'supply', x: 0, text: '補給復旧' }]);
  expect(deps.scheduleJitteredEncirclementTicksRefresh).toHaveBeenCalledWith(false, true);
});

it('補給切れだけがある大量差分でも比較元を保持して即時再取得する', () => {
  const { deps, buffers } = makeDeps();
  buffers.sabEnabled = true;
  deps.params.encirclementTicksMapRef.current.clear();
  deps.params.supplyCutTicksMapRef = { current: new Map([[0, { ownerFactionId: 2, ticks: 3 }]]) };
  createNetWorkerMessageHandler(deps, vi.fn())({ data: {
    type: 'dirtyRect', bufferGen: 1, boardWidth: 4, boardHeight: 4,
    minX: 0, minY: 0, maxX: 3, maxY: 3, writtenSeq: 2, boardVersion: 2,
  }} as MessageEvent);
  expect(deps.params.supplyCutTicksMapRef.current.size).toBe(1);
  expect(deps.scheduleJitteredEncirclementTicksRefresh).toHaveBeenCalledWith(false, true);
});

it.each([true, false])('50万マス・4閲覧者で重ね塗りの優先GETを省き橋には追随する SAB=%s', async sab => {
  vi.useFakeTimers();
  const get = vi.fn(async () => ({ ok: true, json: async () => ({ cells: [] }) }));
  vi.stubGlobal('fetch', get);
  try {
    const viewers = Array.from({ length: 4 }, () => {
      const { deps, buffers } = makeDeps();
      Object.assign(buffers, { sabEnabled: sab, boardWidth: 1000, boardHeight: 500,
        rawCells: new Uint8Array(4000000), gpuTex: new Uint8Array(2000000) });
      buffers.rawCells.set([1, 1, 1, 0, 1]);
      Object.assign(deps.params.stateRef.current.season, {
        game_rules: { encirclement_capture_ticks: 0 },
        cost_config: { encirclement_attack_discount_pct: 20 },
      });
      const ctrl = createEncirclementSyncController({
        encirclementTicksMapRef: { current: new Map() }, logicWorkerRef: { current: null },
        refreshActiveInspectRef: { current: vi.fn() }, scheduleMultiSelectPlanRef: { current: vi.fn() },
        unmountedRef: { current: false },
      });
      deps.scheduleJitteredEncirclementTicksRefresh = ctrl.scheduleJitteredEncirclementTicksRefresh;
      const handler = createNetWorkerMessageHandler(deps, vi.fn());
      return (v: number, geographyChanged: boolean) => {
        const bytes = new Uint8Array(sab ? 12 : FALLBACK_PATCH_STRIDE);
        bytes.set([0, 0, 0, 0, 1, 1, v + 1, 0, geographyChanged ? 2 : 1]);
        if (sab) buffers.rawCells.set(bytes.subarray(4, 12));
        handler({ data: { type: sab ? 'dirtyRect' : 'dirtyRectFallback', boardVersion: v,
          bufferGen: 1, boardWidth: 1000, boardHeight: 500, minX: 0, minY: 0, maxX: 0, maxY: 0,
          count: 1, writtenSeq: v * 2, recolorOnly: false, geographyChanged,
          dirtyCells: bytes.buffer, patchBytes: bytes.buffer } } as MessageEvent);
      };
    });
    for (let v = 1; v <= 10; v++) {
      viewers.forEach(send => send(v, false));
      await vi.advanceTimersByTimeAsync(200);
    }
    const layers = get.mock.calls.length;
    viewers.forEach(send => send(11, true));
    await vi.advanceTimersByTimeAsync(150);
    expect([layers, get.mock.calls.length - layers]).toEqual([0, 4]);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it.each([true, false])('同じ復旧の中核と隣接セルは波紋2個・ラベル1個 HTTP先着=%s', async httpFirst => {
  const { deps, buffers } = makeDeps();
  const supply = { current: new Map() };
  deps.params.supplyCutTicksMapRef = supply;
  const fx = deps.params.fxListRef.current;
  buffers.rawCells.set([1, 1, 1, 0, 2, 0, 0, 0, 1, 1, 1, 0, 2]);
  const ctrl = createEncirclementSyncController({
    encirclementTicksMapRef: deps.params.encirclementTicksMapRef, supplyCutTicksMapRef: supply,
    logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
    scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
    onSupplyRestored: (prev, next, label) => restoreSupply(fx, prev, next, buffers, 0, label),
  });
  deps.noteCoreLabel = ctrl.noteCoreLabel;
  deps.noteEncirclementDiffVersion = ctrl.noteDiffBoardVersion;
  deps.shouldSkipEncirclementPruning = ctrl.shouldSkipEncirclementPruning;
  vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce({ ok: true, json: async () =>
    ({ board_version: 1, supply_cut_cells: [[0, 2, 3], [1, 2, 3]] }) })
    .mockResolvedValue({ ok: true, json: async () => ({ board_version: 2, supply_cut_cells: [] }) }));
  try {
    await ctrl.refreshEncirclementTicks();
    if (httpFirst) await ctrl.refreshEncirclementTicks();
    const bytes = new Uint8Array(FALLBACK_PATCH_STRIDE);
    bytes.set([0, 0, 0, 0, 1, 1, 1, 1, 2]);
    createNetWorkerMessageHandler(deps, vi.fn())({ data: {
      type: 'dirtyRectFallback', bufferGen: 1, boardWidth: 4, boardHeight: 4,
      minX: 0, minY: 0, maxX: 0, maxY: 0, count: 1, boardVersion: 2, patchBytes: bytes.buffer,
    }} as MessageEvent);
    if (!httpFirst) await ctrl.refreshEncirclementTicks();
    expect(fx.filter(f => f.kind === 'supply').map(f => f.x).sort()).toEqual([0, 1]);
    expect(fx.filter(f => f.text === '補給復旧')).toHaveLength(1);
  } finally {
    vi.unstubAllGlobals();
  }
});

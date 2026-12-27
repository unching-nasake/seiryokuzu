import { createEncirclementSyncController } from './encirclementSync';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  FALLBACK_PATCH_STRIDE,
  STATUS_ERROR,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
} from '../../../shared/protocol';
import type { BatchActionOutcome } from '../../appHelpers';
import {
  createNetWorkerMessageHandler,
  type NetWorkerHandlerDeps,
} from './netWorkerHandler';
import { makeDeps } from './netWorkerHandler.testHelpers';

describe('netWorkerHandler (wsSync & session)', () => {
  beforeEach(() => {
    if (typeof (globalThis as { window?: unknown }).window === 'undefined') {
      (globalThis as { window?: unknown }).window = globalThis;
    }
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

  it('本人確定前の auto_paint_executed は保留枠を消費せず、50件目の core_attacked を保持する', () => {
    const pendingUserEventsRef = { current: [] as Array<{ event: { type: string; [k: string]: unknown }; wsGen?: number; queuedAtMs: number }> };
    const processServerEvent = vi.fn();
    const { deps } = makeDeps({
      userInitializedRef: { current: false },
      pendingUserEventsRef,
    });
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    for (let i = 0; i < 49; i++) {
      handler({
        data: {
          type: 'serverEvent',
          event: { type: 'war_declared', attacker_faction_id: i + 1, defender_faction_id: 99 },
          wsGen: 3,
        },
      } as MessageEvent);
    }
    handler({
      data: {
        type: 'serverEvent',
        event: {
          type: 'auto_paint_executed',
          spent_ap: 10,
          painted_cells: 3,
          reinforced_cells: 1,
          recolored_cells: 2,
        },
        wsGen: 3,
      },
    } as MessageEvent);
    const lastCoreAttacked = {
      type: 'core_attacked',
      defender_faction_id: 1,
      attacker_faction_id: 2,
      attacker_name: '赤帝国',
      cells: [[10, 20]],
      captured_count: 1,
    };
    handler({
      data: {
        type: 'serverEvent',
        event: lastCoreAttacked,
        wsGen: 3,
      },
    } as MessageEvent);

    expect(pendingUserEventsRef.current).toHaveLength(50);
    expect(pendingUserEventsRef.current.some((q) => q.event.type === 'auto_paint_executed')).toBe(false);
    expect(pendingUserEventsRef.current[49]).toMatchObject({ event: lastCoreAttacked, wsGen: 3 });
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
        wsConnSeq: 1, event: { type: 'ap_granted', amount: 10, ap_version: 100 },
      },
    } as MessageEvent);
    expect(pendingUserEventsRef.current).toHaveLength(2);

    // 2. サーバー再起動で実切断 → 同一 wsGen=3 で自動再接続
    scheduleUserRefresh.mockClear();
    handler({ data: { type: 'wsStatus', connected: false, wsGen: 3 } } as MessageEvent);
    expect(pendingUserEventsRef.current).toHaveLength(0);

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
          contentId: expect.any(Number),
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
          contentId: expect.any(Number),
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
          contentId: expect.any(Number),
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

});

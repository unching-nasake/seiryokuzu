import { describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
  type HoverInfo,
  type UserProfile,
} from '../../../shared/protocol';
import type { SharedBoardBuffers } from '../../../shared/sab';
import type { PendingWarAction } from '../../appHelpers';
import type { SentBatchActionQueueItem } from '../../useMultiSelectController';
import {
  createNetWorkerMessageHandler,
  type NetWorkerHandlerDeps,
} from '../gameWorkers/netWorkerHandler';
import {
  confirmPendingWarAction,
  sendSingleAction,
  type ConfirmPendingWarActionDeps,
  type SendSingleActionDeps,
} from './sendSingleAction';
import {
  executeSingleCellAction,
  type ExecuteSingleCellActionDeps,
} from './singleCellAction';

function makeUser(overrides?: Partial<UserProfile>): UserProfile {
  return {
    id: 42,
    username: 'tester',
    faction_id: 3,
    ap: 20,
    logout_id: 'logout-abc',
    permissions: {
      can_recolor: true,
      can_declare_war: true,
      can_approve_join: false,
      can_kick: false,
      can_edit_auto_paint: false,
      can_manage_diplomacy: false,
      can_manage_faction: false,
    },
    ...overrides,
  } as unknown as UserProfile;
}

function makeSendDeps(overrides?: Partial<SendSingleActionDeps>) {
  const postMessage = vi.fn();
  const deps: SendSingleActionDeps = {
    netWorkerRef: { current: { postMessage } as unknown as Worker },
    nextActionIdRef: { current: 10 },
    wsGenRef: { current: 7 },
    sentActionQueueRef: { current: [] as SentBatchActionQueueItem[] },
    boardSyncConnSeqRef: { current: 5 },
    glContextLossSeqRef: { current: 2 },
    ...overrides,
  };
  return { deps, postMessage };
}

describe('sendSingleAction', () => {
  it('通常操作で ID 採番・FIFO 登録・Worker 送信を行い、一括用状態を混ぜない', () => {
    const { deps, postMessage } = makeSendDeps();

    const r1 = sendSingleAction(deps, {
      x: 1,
      y: 2,
      mode: 0,
      colorId: 4,
      costAp: 2,
      costKnown: true,
      confirmWar: false,
      expectedFactionId: 3,
      expectedUserId: 42,
      expectedLogoutId: 'logout-abc',
    });
    const r2 = sendSingleAction(deps, {
      x: 3,
      y: 4,
      mode: 2,
      colorId: 9,
      costAp: 1,
      costKnown: false,
      confirmWar: false,
      expectedFactionId: 3,
      expectedUserId: 42,
    });

    expect(r1).toEqual({ ok: true, actionId: 11 });
    expect(r2).toEqual({ ok: true, actionId: 12 });
    expect(deps.nextActionIdRef.current).toBe(12);
    expect(deps.sentActionQueueRef.current).toEqual([
      {
        id: 11,
        x: 1,
        y: 2,
        mode: 0,
        colorId: 4,
        costAp: 2,
        costKnown: true,
        glLossSeq: 2,
        wsConnSeq: 5,
      },
      {
        id: 12,
        x: 3,
        y: 4,
        mode: 2,
        colorId: 9,
        costAp: 1,
        costKnown: false,
        glLossSeq: 2,
        wsConnSeq: 5,
      },
    ]);
    expect(deps.sentActionQueueRef.current[0].wasBatch).toBeUndefined();
    expect(postMessage).toHaveBeenNthCalledWith(1, {
      type: 'sendAction',
      actionId: 11,
      x: 1,
      y: 2,
      mode: 0,
      colorId: 4,
      confirmWar: false,
      expectedFactionId: 3,
      expectedUserId: 42,
      expectedLogoutId: 'logout-abc',
      wsGen: 7,
      wsConnSeq: 5,
    });
    expect(postMessage).toHaveBeenNthCalledWith(2, {
      type: 'sendAction',
      actionId: 12,
      x: 3,
      y: 4,
      mode: 2,
      colorId: 9,
      confirmWar: false,
      expectedFactionId: 3,
      expectedUserId: 42,
      wsGen: 7,
      wsConnSeq: 5,
    });
  });

  it('Worker 未接続時は FIFO に積まず操作 ID も進めずエラー通知を出す', () => {
    const addToast = vi.fn();
    const { deps } = makeSendDeps({ netWorkerRef: { current: null }, addToast });

    const res = sendSingleAction(deps, {
      x: 1,
      y: 1,
      mode: 0,
      colorId: 0,
      costAp: 1,
      costKnown: true,
      confirmWar: false,
    });

    expect(res).toEqual({ ok: false, reason: 'worker_unavailable' });
    expect(deps.nextActionIdRef.current).toBe(10);
    expect(deps.sentActionQueueRef.current).toEqual([]);
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('通信の準備'), 'error');
  });

  it('postMessage が例外を投げた場合は今回分だけを FIFO から取り除きエラー通知を出し先行順序を保つ', () => {
    const postError = new Error('worker terminated');
    const addToast = vi.fn();
    let calls = 0;
    const postMessage = vi.fn(() => {
      calls += 1;
      if (calls === 2) throw postError;
    });
    const { deps } = makeSendDeps({
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      addToast,
    });

    const first = sendSingleAction(deps, {
      x: 1,
      y: 1,
      mode: 0,
      colorId: 1,
      costAp: 1,
      costKnown: true,
      confirmWar: false,
    });
    const failed = sendSingleAction(deps, {
      x: 2,
      y: 2,
      mode: 0,
      colorId: 2,
      costAp: 2,
      costKnown: true,
      confirmWar: false,
    });
    const third = sendSingleAction(deps, {
      x: 3,
      y: 3,
      mode: 0,
      colorId: 3,
      costAp: 3,
      costKnown: true,
      confirmWar: false,
    });

    expect(first).toEqual({ ok: true, actionId: 11 });
    expect(failed).toEqual({ ok: false, reason: 'post_failed', error: postError });
    expect(third).toEqual({ ok: true, actionId: 13 });
    expect(addToast).toHaveBeenCalledTimes(1);
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('送信に失敗'), 'error');
    expect(deps.sentActionQueueRef.current.map((e) => ({ id: e.id, x: e.x, y: e.y }))).toEqual([
      { id: 11, x: 1, y: 1 },
      { id: 13, x: 3, y: 3 },
    ]);
  });
});

describe('confirmPendingWarAction', () => {
  const pendingWar: PendingWarAction = {
    x: 5,
    y: 6,
    mode: 0,
    colorId: 2,
    targetFactionId: 9, warScopeVersion: 123n,
    actorFactionId: 3,
    costAp: 4,
  };

  function makeConfirmDeps(overrides?: Partial<ConfirmPendingWarActionDeps>) {
    const { deps: base, postMessage } = makeSendDeps();
    const addToast = vi.fn();
    const setPendingWar = vi.fn();
    const user = makeUser({ ap: 10 });
    const deps: ConfirmPendingWarActionDeps = {
      ...base,
      glContextStatusRef: { current: 'ok' },
      boardSyncedRef: { current: true },
      stateRef: { current: { user } },
      addToast,
      setPendingWar,
      ...overrides,
    };
    return { deps, postMessage, addToast, setPendingWar, user };
  }

  it('参戦範囲のない再確認では送信しない', () => {
    const { deps, postMessage, user } = makeConfirmDeps();
    expect(confirmPendingWarAction(deps, { ...pendingWar, warScopeVersion: undefined }, user))
      .toEqual({ ok: false, reason: 'missing_scope' });
    expect(postMessage).not.toHaveBeenCalled();
  });

  it('確認を経由した支援でも確認時の受益国を送る', () => {
    const { deps, postMessage, user } = makeConfirmDeps();
    confirmPendingWarAction(deps, { ...pendingWar, expectedOwner: 7 }, user);
    expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ expectedOwner: 7, warActorFactionId: 3 }));
  });

  it('開戦確認後に confirmWar=true と本人・世代情報付きで送信し確認モーダルを閉じる', () => {
    const { deps, postMessage, setPendingWar, user } = makeConfirmDeps();

    const res = confirmPendingWarAction(deps, pendingWar, user);

    expect(res).toEqual({ ok: true, actionId: 11 });
    expect(setPendingWar).toHaveBeenCalledWith(null);
    expect(deps.sentActionQueueRef.current).toEqual([
      {
        id: 11,
        x: 5,
        y: 6,
        mode: 0,
        colorId: 2,
        costAp: 4,
        costKnown: true,
        warTargetFactionId: 9, warActorFactionId: 3, warScopeVersion: 123n,
        glLossSeq: 2,
        wsConnSeq: 5,
      },
    ]);
    expect(postMessage).toHaveBeenCalledWith({
      type: 'sendAction',
      actionId: 11,
      x: 5,
      y: 6,
      mode: 0,
      colorId: 2,
      confirmWar: true,
      warTargetFactionId: 9,
      warActorFactionId: 3,
      warMaxCostAp: 4, warScopeVersion: 123n,
      expectedUserId: 42,
      expectedLogoutId: 'logout-abc',
      wsGen: 7,
      wsConnSeq: 5,
    });
  });

  it('描画喪失中は送信せず確認モーダルを閉じる', () => {
    const { deps, postMessage, addToast, setPendingWar, user } = makeConfirmDeps({
      glContextStatusRef: { current: 'lost' },
    });

    const res = confirmPendingWarAction(deps, pendingWar, user);

    expect(res).toEqual({ ok: false, reason: 'gl_lost' });
    expect(postMessage).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toEqual([]);
    expect(setPendingWar).toHaveBeenCalledWith(null);
    expect(addToast).toHaveBeenCalledTimes(1);
  });

  it('盤面未同期時は送信せず同期中案内を表示してモーダルを維持する', () => {
    const { deps, postMessage, addToast, setPendingWar, user } = makeConfirmDeps({
      boardSyncedRef: { current: false },
    });

    const res = confirmPendingWarAction(deps, pendingWar, user);

    expect(res).toEqual({ ok: false, reason: 'board_unsynced' });
    expect(postMessage).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toEqual([]);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(
      '盤面を同期中です。同期完了後に再度お試しください',
      'info'
    );
  });

  it('AP不足時は送信せずエラーを表示してモーダルを維持する', () => {
    const { deps, postMessage, addToast, setPendingWar, user } = makeConfirmDeps({
      stateRef: { current: { user: makeUser({ ap: 3 }) } },
    });

    const res = confirmPendingWarAction(deps, pendingWar, user);

    expect(res).toEqual({ ok: false, reason: 'insufficient_ap' });
    expect(postMessage).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toEqual([]);
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith('APが不足しています（必要: 4 AP / 保有: 3 AP）', 'error');
  });

  it('開戦確認で worker_unavailable / post_failed 時はエラー表示してモーダルを維持し、最新状態で手動再試行できる', () => {
    const { deps, addToast, setPendingWar, user } = makeConfirmDeps({
      netWorkerRef: { current: null },
    });

    // 1. Worker 未接続 → 失敗表示・モーダル維持・キュー空
    const res1 = confirmPendingWarAction(deps, pendingWar, user);
    expect(res1).toEqual({ ok: false, reason: 'worker_unavailable' });
    expect(addToast).toHaveBeenLastCalledWith(expect.stringContaining('通信の準備'), 'error');
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toEqual([]);

    // 2. Worker 接続したが postMessage 失敗 → 失敗表示・FIFO 巻き戻し・モーダル維持
    let shouldFail = true;
    const postMessage = vi.fn(() => {
      if (shouldFail) throw new Error('post failed');
    });
    deps.netWorkerRef.current = { postMessage } as unknown as Worker;

    const res2 = confirmPendingWarAction(deps, pendingWar, user);
    expect(res2.ok).toBe(false);
    expect(res2).toMatchObject({ ok: false, reason: 'post_failed' });
    expect(addToast).toHaveBeenLastCalledWith(expect.stringContaining('送信に失敗'), 'error');
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(deps.sentActionQueueRef.current).toEqual([]);

    // 3. 再試行前に最新状態の AP が不足していれば再試行を拒否する
    shouldFail = false;
    deps.stateRef.current = { user: makeUser({ ap: 2, logout_id: 'logout-latest' }) };
    const res3 = confirmPendingWarAction(deps, pendingWar, user);
    expect(res3).toEqual({ ok: false, reason: 'insufficient_ap' });
    expect(setPendingWar).not.toHaveBeenCalled();
    expect(postMessage).toHaveBeenCalledTimes(1);

    // 4. 最新状態で AP が十分なら手動再試行で送信成功し、初めてモーダルを閉じる
    deps.stateRef.current = { user: makeUser({ ap: 10, logout_id: 'logout-latest' }) };
    const res4 = confirmPendingWarAction(deps, pendingWar, user);
    expect(res4).toEqual({ ok: true, actionId: 12 });
    expect(setPendingWar).toHaveBeenCalledWith(null);
    expect(deps.sentActionQueueRef.current.map((e) => e.id)).toEqual([12]);
    expect(postMessage).toHaveBeenLastCalledWith(
      expect.objectContaining({
        type: 'sendAction',
        actionId: 12,
        confirmWar: true,
        expectedLogoutId: 'logout-latest',
      })
    );
  });
});

describe('executeSingleCellAction 経由の未送信表示と再試行', () => {
  it('通常操作で worker_unavailable / post_failed を通知してキューを巻き戻し、復旧後の手動操作で正常送信する', () => {
    const addToast = vi.fn();
    const deps = {
      netWorkerRef: { current: null as Worker | null },
      glContextStatusRef: { current: 'ok' as const },
      glContextLossSeqRef: { current: 1 },
      boardSyncedRef: { current: true },
      boardSyncConnSeqRef: { current: 5 },
      stateRef: {
        current: {
          user: makeUser({ ap: 10 }),
          factions: [{ id: 3 }],
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: null,
          confirmTapMode: false,
        },
      },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 7 },
      sentActionQueueRef: { current: [] as SentBatchActionQueueItem[] },
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 0, hasOldCore: false }),
      readLiveCellForBatch: () => ({
        terrain: 1,
        factionId: 0,
        colorId: 0,
        layers: 0,
        adjacent: true,
      }),
      checkLiveOverseasCoastalAccess: () => true,
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      addToast,
    } as unknown as ExecuteSingleCellActionDeps;

    const info = {
      x: 2,
      y: 3,
      terrain: 1,
      factionId: 0,
      canExecute: true,
      costAp: 1,
      needsWarConfirm: false,
    } as unknown as HoverInfo;

    // 1. Worker 未接続
    executeSingleCellAction(deps, 2, 3, info);
    expect(addToast).toHaveBeenLastCalledWith(expect.stringContaining('通信の準備'), 'error');
    expect(deps.sentActionQueueRef.current).toEqual([]);

    // 2. postMessage 失敗
    let fail = true;
    const postMessage = vi.fn(() => {
      if (fail) throw new Error('post boom');
    });
    deps.netWorkerRef.current = { postMessage } as unknown as Worker;

    executeSingleCellAction(deps, 2, 3, info);
    expect(addToast).toHaveBeenLastCalledWith(expect.stringContaining('送信に失敗'), 'error');
    expect(deps.sentActionQueueRef.current).toEqual([]);

    // 3. 復旧後の手動再クリックで正常送信
    fail = false;
    executeSingleCellAction(deps, 2, 3, info);
    expect(deps.sentActionQueueRef.current).toHaveLength(1);
    expect(deps.sentActionQueueRef.current[0]).toMatchObject({ id: 2, x: 2, y: 3, wsConnSeq: 5 });
    expect(postMessage).toHaveBeenLastCalledWith(
      expect.objectContaining({
        type: 'sendAction',
        actionId: 2,
        x: 2,
        y: 3,
        confirmWar: false,
      })
    );
    executeSingleCellAction(deps, 2, 3, { ...info, factionId: 9, supportOwner: 9 });
    expect(postMessage).toHaveBeenLastCalledWith(expect.objectContaining({
      expectedFactionId: deps.stateRef.current.user!.faction_id, expectedOwner: 9, reinforceOnly: true,
    }));
    Object.assign(deps.stateRef.current, {
      singleSupport: true,
      diplomacy: { wars: [], truces: [], alliances: [{ id: 1, members: [3, 8] }] },
    });
    deps.readLiveCellForBatch = () => ({ terrain: 1, factionId: 8, colorId: 8, layers: 1, adjacent: true });
    executeSingleCellAction(deps, 2, 3, null);
    expect(postMessage).toHaveBeenLastCalledWith(expect.objectContaining({
      expectedFactionId: 3, expectedOwner: 8, reinforceOnly: true,
    }));
  });
});

describe('sendSingleAction と遅延応答の整合', () => {
  function makeHandlerHarness() {
    const rawCells = new Uint8Array(4 * 4 * CELL_BYTES);
    const gpuTex = new Uint8Array(4 * 4 * 4);
    const buffers: SharedBoardBuffers = {
      sabEnabled: false,
      boardWidth: 4,
      boardHeight: 4,
      rawCellsBuffer: rawCells.buffer,
      gpuTexBuffer: gpuTex.buffer,
      rawCells,
      gpuTex,
      fallbackRev: 0,
      terrainRev: 0,
    };
    const sentActionQueueRef = { current: [] as SentBatchActionQueueItem[] };
    const wsGenRef = { current: 7 };
    const boardSyncConnSeqRef = { current: 5 as number | null };
    const glContextLossSeqRef = { current: 1 };
    const fxListRef = { current: [] as Array<{ x: number; y: number }> };
    const syncUserAp = vi.fn();
    const onActionApplied = vi.fn();
    const setPendingWar = vi.fn();
    const postMessage = vi.fn();

    const sendDeps: SendSingleActionDeps = {
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      nextActionIdRef: { current: 0 },
      wsGenRef,
      sentActionQueueRef,
      boardSyncConnSeqRef,
      glContextLossSeqRef,
    };

    const handler = createNetWorkerMessageHandler(
      {
        params: {
          buffersRef: { current: buffers },
          bufferGenRef: { current: 1 },
          wsGenRef,
          boardSyncConnSeqRef,
          glContextLossSeqRef,
          timelapseModeRef: { current: false },
          encirclementTicksMapRef: { current: new Map() },
          sentActionQueueRef,
          batchActionWaitersRef: { current: new Map() },
          rejectAllBatchWaitersRef: { current: vi.fn() },
          onlineCountFromWsRef: { current: false },
          hasWsConnectedOnceRef: { current: true },
          setWsConnected: vi.fn(),
          addToast: vi.fn(),
          scheduleNotifReconnectFetch: vi.fn(),
          stateRef: {
            current: {
              user: makeUser({ ap: 20 }),
              factions: [{ id: 3, color_id: 1, initial_core_used: 0 }],
              diplomacy: { wars: [], truces: [], alliances: [] },
              season: { game_rules: { initial_core_quota: 500 } },
              actionMode: 0,
              selectedColorId: 1,
            },
          },
          seasonInitializedRef: { current: true },
          logicWorkerRef: { current: { postMessage: vi.fn() } },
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
          setPendingWar,
          fxListRef,
          reducedMotionRef: { current: false },
          recordRecentColor: vi.fn(),
          syncUserAp,
          onActionApplied,
          scheduleUserRefresh: vi.fn(),
          scheduleDiplomacyRefreshNow: vi.fn(),
          diplomacyGenRef: { current: 0 },
          setDiplomacy: vi.fn(),
        } as unknown as NetWorkerHandlerDeps['params'],
        renderer: {
          uploadFullBoard: vi.fn(),
          uploadDirtyRect: vi.fn(),
          requestRender: vi.fn(),
          isReady: () => true,
        } as unknown as NetWorkerHandlerDeps['renderer'],
        logicWorker: { postMessage: vi.fn() } as unknown as Worker,
        clearScheduledLabelRecompute: vi.fn(),
        clearLabelFailRetry: vi.fn(),
        labelsStaleRef: { current: false },
        inFlightLabelBoardVersionRef: { current: 0 },
      } as unknown as NetWorkerHandlerDeps,
      vi.fn()
    );

    return {
      sendDeps,
      handler,
      sentActionQueueRef,
      boardSyncConnSeqRef,
      glContextLossSeqRef,
      fxListRef,
      setPendingWar,
      syncUserAp,
      onActionApplied,
    };
  }

  it('描画喪失後に到着した遅延 WAR_CONFIRM では FIFO・AP 同期のみ行い確認モーダルを開かない', () => {
    const h = makeHandlerHarness();
    const sent = sendSingleAction(h.sendDeps, {
      x: 1,
      y: 2,
      mode: 0,
      colorId: 1,
      costAp: 2,
      costKnown: true,
      confirmWar: false,
      expectedFactionId: 3,
      expectedUserId: 42,
    });
    expect(sent).toEqual({ ok: true, actionId: 1 });

    // 送信後に WebGL コンテキスト喪失が発生
    h.glContextLossSeqRef.current = 2;

    h.handler({
      data: {
        type: 'actionResult',
        wsGen: 7,
        wsConnSeq: 5,
        actionId: 1,
        status: STATUS_WAR_CONFIRM,
        targetFaction: 9,
        costAp: 2,
        ap: 20,
        apVersion: 1,
      },
    } as MessageEvent);

    expect(h.sentActionQueueRef.current).toEqual([]);
    expect(h.setPendingWar).not.toHaveBeenCalled();
    expect(h.syncUserAp).toHaveBeenCalledWith(20);
  });

  it('再接続後に旧接続の遅延応答が届いても新接続の FIFO エントリと応答順を壊さない', () => {
    const h = makeHandlerHarness();
    // 接続 5 で送信
    expect(
      sendSingleAction(h.sendDeps, {
        x: 0,
        y: 0,
        mode: 0,
        colorId: 1,
        costAp: 1,
        costKnown: true,
        confirmWar: false,
      })
    ).toEqual({ ok: true, actionId: 1 });

    // 切断して再接続（wsConnSeq=6）
    h.handler({
      data: { type: 'wsStatus', wsGen: 7, wsConnSeq: 5, connected: false },
    } as MessageEvent);
    h.handler({
      data: { type: 'wsStatus', wsGen: 7, wsConnSeq: 6, connected: true },
    } as MessageEvent);
    h.boardSyncConnSeqRef.current = 6;

    expect(
      sendSingleAction(h.sendDeps, {
        x: 2,
        y: 3,
        mode: 0,
        colorId: 1,
        costAp: 1,
        costKnown: true,
        confirmWar: false,
      })
    ).toEqual({ ok: true, actionId: 2 });

    // 旧接続 (wsConnSeq=5) の遅延応答が到着 → 無視され、新接続 (wsConnSeq=6) の FIFO は無傷
    h.handler({
      data: {
        type: 'actionResult',
        wsGen: 7,
        wsConnSeq: 5,
        actionId: 1,
        status: STATUS_OK,
        ap: 19,
        apVersion: 1,
      },
    } as MessageEvent);

    expect(h.sentActionQueueRef.current.map((e) => e.id)).toEqual([2]);
    expect(h.syncUserAp).not.toHaveBeenCalled();

    // 新接続 (wsConnSeq=6) の応答が到着 → 正しく消費・反映される
    h.handler({
      data: {
        type: 'actionResult',
        wsGen: 7,
        wsConnSeq: 6,
        actionId: 2,
        status: STATUS_OK,
        ap: 18,
        apVersion: 2,
      },
    } as MessageEvent);

    expect(h.sentActionQueueRef.current).toEqual([]);
    expect(h.syncUserAp).toHaveBeenCalledWith(18);
    expect(h.fxListRef.current).toHaveLength(1);
    expect(h.fxListRef.current[0]).toMatchObject({ x: 2, y: 3 });
  });

  it('confirmPendingWarAction はタイムラプス中または旧ライブ表示世代の確認を破棄して送信せず、復帰後の新世代確認は送信する', () => {
    const postMessage = vi.fn();
    const setPendingWar = vi.fn();
    const addToast = vi.fn();
    const timelapseModeRef = { current: false };
    const liveViewGenRef = { current: 1 };
    const sentActionQueueRef = { current: [] as SentBatchActionQueueItem[] };
    const user = {
      id: 42,
      username: 'alice',
      faction_id: 3,
      ap: 50,
      max_ap: 100,
      logout_id: 'logout-1',
    } as unknown as UserProfile;

    const baseDeps = {
      netWorkerRef: { current: { postMessage } as unknown as Worker },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 7 },
      sentActionQueueRef,
      boardSyncConnSeqRef: { current: 5 },
      glContextLossSeqRef: { current: 0 },
      glContextStatusRef: { current: 'ok' as const },
      liveViewGenRef,
      timelapseModeRef,
      boardSyncedRef: { current: true },
      stateRef: { current: { user } },
      addToast,
      setPendingWar,
    };

    const oldPendingWar = {
      x: 4,
      y: 5,
      mode: 0 as const,
      colorId: 1,
      targetFactionId: 9, warScopeVersion: 123n,
      actorFactionId: 3,
      costAp: 5,
      liveViewGen: 1,
    };

    // 1) 切替前に表示済みの確認をタイムラプス中に確定しようとしても破棄され送信されない
    timelapseModeRef.current = true;
    liveViewGenRef.current = 2;
    expect(confirmPendingWarAction(baseDeps, oldPendingWar, user)).toEqual({
      ok: false,
      reason: 'stale_live_view',
    });
    expect(setPendingWar).toHaveBeenLastCalledWith(null);
    expect(postMessage).not.toHaveBeenCalled();

    // 2) ライブ復帰後でも旧世代(liveViewGen=1)の確認は破棄され送信されない
    timelapseModeRef.current = false;
    expect(confirmPendingWarAction(baseDeps, oldPendingWar, user)).toEqual({
      ok: false,
      reason: 'stale_live_view',
    });
    expect(postMessage).not.toHaveBeenCalled();

    // 3) ライブ復帰後の新規確認(liveViewGen=2)は正常に送信される
    const freshPendingWar = { ...oldPendingWar, liveViewGen: 2 };
    const res = confirmPendingWarAction(baseDeps, freshPendingWar, user);
    expect(res).toEqual({ ok: true, actionId: 1 });
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(sentActionQueueRef.current[0]?.liveViewGen).toBe(2);
  });
});

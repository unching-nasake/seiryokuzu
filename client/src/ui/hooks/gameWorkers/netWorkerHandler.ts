import { LAYER_HEATMAP_VALUE_MIN_ZOOM } from '../../../shared/layerHeatmap';
import { autoPaintTargetsIntersectDirtyRects } from '../../../shared/autoPaint';
import { resolveSupport } from '../../../shared/diplomacy';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { formatAp, formatApInText } from '../../../shared/apFormat';
import {
  pruneEncirclementActiveOnCellBytes,
  pruneEncirclementTicksOnCellBytes,
} from '../../../shared/encirclement';
import {
  AP_UNCHANGED,
  CELL_BYTES,
  DEFAULT_INITIAL_CORE_QUOTA,
  FALLBACK_PATCH_STRIDE,
  MAX_LAYERS,
  packAllCellsToRgba8ui,
  packCellToRgba8ui,
  PALETTE_HEX,
  STATUS_ERROR,
  STATUS_OK,
  STATUS_WAR_CONFIRM,
} from '../../../shared/protocol';
import { SharedBoardBuffers } from '../../../shared/sab';
import {
  buildSiegeSoundKey,
  playEncirclementCollapseSound,
  playNoticeSound,
  playPaintSound,
  playRecolorSound,
  playSharedEffectSound,
} from '../../../shared/sound';
import { areSpansVisibleInCamera, buildCollapseFxItems } from '../../siegeEffects';
import {
  shouldRefreshFactionsForCoreSync,
  PRIVATE_DIPLOMACY_NOTICES,
  USER_DEPENDENT_EVENT_TYPES,
} from '../../appHelpers';
import {
  dequeueActionResult,
  removeFailedActionFromQueue,
  takeBatchActionWaiter,
} from '../actionQueueHelpers';
import { processServerEvent as dispatchServerEvent } from '../processServerEvent';
import { RefBox } from '../useNotificationController';
import { addWarToDiplomacy } from '../serverEvent/helpers';
import { isGlContextBlocked } from '../glContextGuard';
import type { RecentExtinctMyFaction } from '../serverEvent/types';
import { reconcileSabDirtyRectEncirclement } from './encirclementSync';
import {
  createBatchCellReconciler,
  pickBatchCellReconcilerDeps,
  shouldRemoveTimedOutBatchCell,
} from './batchCellReconciler';
import { UseGameWorkersParams, WsSessionIdentityState } from './types';

export { shouldRemoveTimedOutBatchCell };

function parseWsSessionReadyIdentityPayload(
  event: Record<string, unknown>
): { userId: number | null; logoutId: string | null } | null {
  const rawUserId = event.user_id;
  const rawLogoutId = event.logout_id;
  if (rawUserId === null && rawLogoutId === null) {
    return { userId: null, logoutId: null };
  }
  if (
    typeof rawUserId === 'number' &&
    Number.isSafeInteger(rawUserId) &&
    rawUserId > 0 &&
    typeof rawLogoutId === 'string' &&
    rawLogoutId.length > 0
  ) {
    return { userId: rawUserId, logoutId: rawLogoutId };
  }
  return null;
}

/** 現在の物理 WS 接続の本人・セッション情報が画面のユーザー状態と一致するか判定する */
export function matchesScreenIdentity(
  wsIdentity: WsSessionIdentityState | null,
  userInitialized: boolean,
  user: { id: number; logout_id?: string } | null
): boolean {
  if (!wsIdentity || !userInitialized) return false;
  if (user === null) {
    return wsIdentity.userId === null && wsIdentity.logoutId === null;
  }
  return (
    wsIdentity.userId === user.id &&
    typeof user.logout_id === 'string' &&
    user.logout_id.length > 0 &&
    wsIdentity.logoutId === user.logout_id
  );
}

export interface NetWorkerHandlerDeps {
  params: UseGameWorkersParams;
  renderer: BoardGLRenderer;
  netWorker: Worker;
  logicWorker: Worker;
  labelsStaleRef: RefBox<boolean>;
  inFlightLabelBoardVersionRef: RefBox<number>;
  initialUrlFocusedRef: RefBox<boolean>;
  clearScheduledLabelRecompute: () => void;
  clearLabelFailRetry: () => void;
  scheduleLabelRecompute: () => void;
  scheduleActiveInspectRefresh: () => void;
  scheduleJitteredEncirclementTicksRefresh: (reset?: boolean) => void;
  noteEncirclementSnapshotVersion?: (
    boardVersion?: number,
    wsConnSeq?: number,
    authoritativeOrBufferGen?: boolean | number,
    bufferGen?: number
  ) => void;
  noteEncirclementDiffVersion?: (
    boardVersion?: number,
    invalidatedCells?: number[],
    overflow?: boolean
  ) => void;
  shouldSkipEncirclementPruning?: (diffBoardVersion?: number) => boolean;
  resetEncirclementAdoptedBoardVersion?: () => void;
  lastServerApSyncVersionRef?: RefBox<number>;
  reallocateForBoardSize: (nextWidth: number, nextHeight?: number) => void;
}

/** `serverEvent` を既存の `processServerEvent` へ橋渡しするディスパッチャを生成する */
export function createServerEventDispatcher(deps: NetWorkerHandlerDeps) {
  const { params, renderer, netWorker } = deps;
  const lastServerApSyncVersionRef: RefBox<number> = (deps.lastServerApSyncVersionRef ??= {
    current: 0,
  });
  const recentExtinctMyFactionRef: RefBox<RecentExtinctMyFaction | null> = { current: null };
  let lastApSyncWsGen = params.wsGenRef.current;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return (e: any, eventWsGen?: number) => {
    const curWsGen = eventWsGen ?? params.wsGenRef.current;
    if (curWsGen !== lastApSyncWsGen) {
      lastApSyncWsGen = curWsGen;
      lastServerApSyncVersionRef.current = 0;
      recentExtinctMyFactionRef.current = null;
    }
    return dispatchServerEvent(e, {
      stateRef: params.stateRef,
      modalRef: params.modalRef,
      unmountedRef: params.unmountedRef,
      seasonInitializedRef: params.seasonInitializedRef,
      appliedDiplomacySeqRef: params.appliedDiplomacySeqRef,
      appliedUserSeqRef: params.appliedUserSeqRef,
      authGenRef: params.authGenRef,
      apVersionRef: params.apVersionRef,
      autoPaintVersionRef: params.autoPaintVersionRef,
      factionRoleVersionRef: params.factionRoleVersionRef,
      clientInstanceIdRef: params.clientInstanceIdRef,
      autoPaintEditActiveRef: params.autoPaintEditActiveRef,
      autoPaintDraftRef: params.autoPaintDraftRef,
      autoPaintModalDirtyRef: params.autoPaintModalDirtyRef,
      wsGenRef: params.wsGenRef,
      seasonStatusGenRef: params.seasonStatusGenRef,
      userGenRef: params.userGenRef,
      appliedUserGenRef: params.appliedUserGenRef,
      joinCheckGenRef: params.joinCheckGenRef,
      listFactionsGenRef: params.listFactionsGenRef,
      inFlightListFactionsCountRef: params.inFlightListFactionsCountRef,
      diplomacyGenRef: params.diplomacyGenRef,
      replayContextRef: params.replayContextRef,
      replayItemQueuedAtRef: params.replayItemQueuedAtRef,
      notifSeqRef: params.notifSeqRef,
      resolvedJoinReqSeqRef: params.resolvedJoinReqSeqRef,
      joinPermRevokedSeqRef: params.joinPermRevokedSeqRef,
      recentSelfAcceptedCeasefireRef: params.recentSelfAcceptedCeasefireRef,
      onNotificationsRead: params.onNotificationsRead,
      cessionPreviewRef: params.cessionPreviewRef,
      ceasefirePreviewRef: params.ceasefirePreviewRef,
      closeCeasefirePreview: params.closeCeasefirePreview,
      knownPhaseRef: params.knownPhaseRef,
      knownSeasonIdRef: params.knownSeasonIdRef,
      knownEndgameBoostRef: params.knownEndgameBoostRef,
      knownEndgameSeasonIdRef: params.knownEndgameSeasonIdRef,
      labelDirtyRef: params.labelDirtyRef,
      onlineCountFromWsRef: params.onlineCountFromWsRef,
      onlineCountWsGenRef: params.onlineCountWsGenRef,
      pendingUserEventsRef: params.pendingUserEventsRef,
      sentActionQueueRef: params.sentActionQueueRef,
      netWorkerPostMessage: (payload) => netWorker.postMessage(payload),
      requestRender: () => renderer.requestRender(),
      requestOverlayRedraw: params.requestOverlayRedrawRef.current,
      buildWsUrl: params.buildWsUrl,
      addToast: params.addToast,
      clearToasts: params.clearToasts,
      pushNotification: params.pushNotification,
      markActionNotificationsRead: params.markActionNotificationsRead,
      reconcileJoinRequestNotifications: params.reconcileJoinRequestNotifications,
      closeActiveBrowserNotifs: params.closeActiveBrowserNotifs,
      clearNotifications: params.clearNotifications,
      resetNotifOnMapRegenerated: params.resetNotifOnMapRegenerated,
      syncEndgameBoostAndNotify: params.syncEndgameBoostAndNotify,
      updateSeasonState: params.updateSeasonState,
      applyFetchedUserProfile: params.applyFetchedUserProfile,
      syncUserAutoPaint: params.syncUserAutoPaint,
      syncUserAp: params.syncUserAp,
      lastServerApSyncVersionRef,
      clearAutoPaintDraft: params.clearAutoPaintDraft,
      resetPrivateStateOnAuthLoss: params.resetPrivateStateOnAuthLoss,
      refreshMetadata: params.refreshMetadata,
      refreshEncirclementTicks: deps.scheduleJitteredEncirclementTicksRefresh,
      refreshActiveInspect: () => params.refreshActiveInspectRef.current(),
      scheduleMultiSelectPlan: () => params.scheduleMultiSelectPlanRef.current(),
      updateBatchDiscountDebt: (debtX100, ttlMs, meta) =>
        params.updateBatchDiscountDebtRef?.current(debtX100, ttlMs, {
          source: 'ws',
          ...meta,
          wsGen: meta?.wsGen ?? eventWsGen ?? params.wsGenRef.current,
        }),
      scheduleJitteredMetadataRefresh: params.scheduleJitteredMetadataRefresh,
      scheduleNotifReconnectFetch: params.scheduleNotifReconnectFetch,
      scheduleListFactions: params.scheduleListFactions,
      scheduleUserRefresh: params.scheduleUserRefresh,
      scheduleDiplomacyRefreshNow: params.scheduleDiplomacyRefreshNow,
      scheduleJitteredDiplomacyRefresh: params.scheduleJitteredDiplomacyRefresh,
      cancelPendingMetadataRefresh: params.cancelPendingMetadataRefresh,
      resetTimelapseOnLifecycleReset: params.resetTimelapseOnLifecycleReset,
      resetAutoPaintOnLifecycleReset: params.resetAutoPaintEditSession,
      resetCessionState: () => params.resetCessionStateRef.current(),
      clearSpawnPickAndDraft: () => {
        params.factionSpawnPickActiveRef.current = false;
        params.setFactionSpawnPickActive(false);
        params.setFactionSpawnCell(null);
        params.setFactionCreateDraft(null);
      },
      clearHoverAndSelectedCell: () => {
        params.clearHoverState();
        params.setSelectedCell(null);
        params.selectedInfoRef.current = null;
        params.notifyInspectListeners();
      },
      clearHighlightedLogArea: () => params.setHighlightedLogArea(null),
      recentExtinctMyFactionRef,
      onEncirclementCollapsed: (batches, tickNumber) => {
        if (params.timelapseModeRef.current || !params.siegeFxListRef) return;
        const cur = params.stateRef.current;
        const curUser = cur.user;
        let myFid = curUser?.faction_id ?? 0;
        const recentExtinct = recentExtinctMyFactionRef.current;
        if (recentExtinct) {
          const sameUser =
            curUser !== null &&
            recentExtinct.userId === (typeof curUser.id === 'number' ? curUser.id : null) &&
            recentExtinct.logoutId === (curUser.logout_id ?? null);
          const sameSeason = recentExtinct.seasonId === cur.season.season_id;
          const sameTick =
            recentExtinct.tickNumber !== null &&
            tickNumber !== null &&
            tickNumber !== undefined &&
            recentExtinct.tickNumber === tickNumber;
          if (myFid <= 0 && sameUser && sameSeason && sameTick) {
            myFid = recentExtinct.factionId;
          } else if (myFid > 0 || !sameUser || !sameSeason || !sameTick) {
            recentExtinctMyFactionRef.current = null;
          }
        }
        const { items, hasMyVictim, hasMyCapture } = buildCollapseFxItems(
          batches,
          cur.boardWidth,
          cur.boardHeight,
          params.factionMapRef.current,
          myFid,
          performance.now()
        );
        if (items.length === 0) return;
        params.siegeFxListRef.current.push(...items);
        params.labelDirtyRef.current = true;
        renderer.requestRender();

        const { width, height } = renderer.getCssSize();
        const visibleInCam = items.some((item) =>
          areSpansVisibleInCamera(item.spans, renderer.camera, width, height)
        );
        if (hasMyVictim || hasMyCapture || visibleInCam) {
          const userKey = cur.user?.logout_id ?? cur.user?.id ?? 'guest';
          const seasonId = cur.season?.season_id ?? 0;
          const fingerprint = JSON.stringify([
            'collapse',
            userKey,
            seasonId,
            tickNumber ?? 'none',
            hasMyVictim ? 'victim' : 'capture',
            buildSiegeSoundKey(items),
          ]);
          void playSharedEffectSound(
            fingerprint,
            () => playEncirclementCollapseSound(hasMyVictim),
            {
              canPlay: () =>
                !params.timelapseModeRef.current &&
                (hasMyVictim || hasMyCapture || visibleInCam),
            }
          );
        }
      },
      clearSiegeFx: () => {
        recentExtinctMyFactionRef.current = null;
        if (params.siegeFxListRef) {
          params.siegeFxListRef.current = [];
        }
      },
      rejectAllBatchWaiters: (reason) => params.rejectAllBatchWaitersRef.current(reason),
      exitMultiSelectMode: () => params.exitMultiSelectModeRef.current(),
      resetWsDisconnectState: params.resetWsDisconnectState,
      reallocateForBoardSize: deps.reallocateForBoardSize,
      setUser: params.setUser,
      setFactions: params.setFactions,
      setDiplomacy: params.setDiplomacy,
      setSeason: params.setSeason,
      setNotifications: params.setNotifications,
      setPinnedFactionId: params.setPinnedFactionId,
      setPendingWar: params.setPendingWar,
      setPendingJoinFactionId: params.setPendingJoinFactionId,
      setCessionPreview: params.setCessionPreview,
      setCessionConfirm: params.setCessionConfirm,
      invalidateCessionProposal: params.invalidateCessionProposal,
      setFactionRefreshSeq: params.setFactionRefreshSeq,
      setLogsLiveSignal: params.setLogsLiveSignal,
      setLogsResetSignal: params.setLogsResetSignal,
      setOnlineUsersLiveSignal: params.setOnlineUsersLiveSignal,
      setOnlineUserCount: params.setOnlineUserCount,
    });
  };
}

interface CoreSyncTargetsCache {
  factions: unknown;
  diplomacy: unknown;
  multiSupport: unknown;
  myFid: number;
  quota: number;
  remaining: number;
  trackedAllyIds: number[] | undefined;
}

const coreSyncTargetsCacheMap = new WeakMap<object, CoreSyncTargetsCache>();

function getCoreSyncTargets(
  stateRef: object,
  cur: NetWorkerHandlerDeps['params']['stateRef']['current']
): { myFid: number; remaining: number; trackedAllyIds: number[] | undefined } {
  const myFid = cur.user?.faction_id ?? 0;
  const quota = cur.season.game_rules?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA;
  const cached = coreSyncTargetsCacheMap.get(stateRef);
  if (
    cached &&
    cached.factions === cur.factions &&
    cached.diplomacy === cur.diplomacy &&
    cached.multiSupport === cur.multiSupport &&
    cached.myFid === myFid &&
    cached.quota === quota
  ) {
    return {
      myFid: cached.myFid,
      remaining: cached.remaining,
      trackedAllyIds: cached.trackedAllyIds,
    };
  }

  let remaining = 0;
  const support =
    myFid > 0 && cur.diplomacy
      ? resolveSupport(cur.diplomacy, myFid, cur.multiSupport)
      : undefined;
  const supportAllies = support?.allies[0];
  const allySet =
    supportAllies && supportAllies.length > 0 ? new Set(supportAllies) : null;
  let trackedAllyIds: number[] | undefined;
  if (myFid > 0) {
    for (const f of cur.factions) {
      if (f.id === myFid) {
        remaining = Math.max(0, quota - (f.initial_core_used ?? 0));
      }
      if (
        allySet &&
        allySet.has(f.id) &&
        f.initial_core_used >= 0 &&
        quota - f.initial_core_used > 0
      ) {
        if (!trackedAllyIds) trackedAllyIds = [];
        trackedAllyIds.push(f.id);
      }
    }
  }
  coreSyncTargetsCacheMap.set(stateRef, {
    factions: cur.factions,
    diplomacy: cur.diplomacy,
    multiSupport: cur.multiSupport,
    myFid,
    quota,
    remaining,
    trackedAllyIds,
  });
  return { myFid, remaining, trackedAllyIds };
}

/** 差分矩形反映後の GPU アップロード・ラベル再計算・UI 再同期をまとめて実行する */
function finalizeDirtyRectUpdate(
  deps: NetWorkerHandlerDeps,
  buf: SharedBoardBuffers,
  msg: {
    dirtyRects?: Array<{ minX: number; minY: number; maxX: number; maxY: number }>;
    minX: number;
    minY: number;
    maxX: number;
    maxY: number;
    writtenSeq?: number;
    hasFactionChange?: boolean;
    layerBounds?: [number, number, number, number] | null;
    changedFactionIds?: number[] | null;
    coreQuotaFactionIds?: number[] | null;
    hasTerritoryLogChange?: boolean;
  }
): void {
  const { params, renderer } = deps;
  if (msg.dirtyRects && msg.dirtyRects.length > 0) {
    for (const r of msg.dirtyRects) {
      renderer.uploadDirtyRect(
        buf.gpuTex,
        r.minX,
        r.minY,
        r.maxX,
        r.maxY,
        buf.ctrl,
        msg.writtenSeq
      );
    }
  } else {
    renderer.uploadDirtyRect(
      buf.gpuTex,
      msg.minX,
      msg.minY,
      msg.maxX,
      msg.maxY,
      buf.ctrl,
      msg.writtenSeq
    );
  }
  params.notifyMinimapListeners();
  const needsLayerRedraw = () => {
    if (renderer.overlayMode !== 2 || renderer.camera.zoom < LAYER_HEATMAP_VALUE_MIN_ZOOM) return false;
    // 旧形式・世代欠落では差分範囲だけで表示の一致を保証できない。
    const seq = renderer.lastCommittedSabSeq;
    if (msg.layerBounds === undefined || (buf.sabEnabled && msg.writtenSeq === undefined) ||
        (msg.writtenSeq !== undefined && (seq == null || ((seq + 2) | 0) !== msg.writtenSeq))) return true;
    if (!msg.layerBounds) return false;
    const [x1, y1, x2, y2] = msg.layerBounds;
    const { width, height } = renderer.getCssSize();
    const { cx, cy, zoom } = renderer.camera;
    const dx = Math.max(1, width) / (2 * zoom);
    const dy = Math.max(1, height) / (2 * zoom);
    return x1 <= Math.floor(cx + dx) && x2 >= Math.floor(cx - dx) &&
      y1 <= Math.floor(cy + dy) && y2 >= Math.floor(cy - dy);
  };
  const isCaptureRectDragging =
    params.autoPaintEditActiveRef.current &&
    params.autoPaintRectDragRef?.current?.active &&
    params.autoPaintRectDragRef.current.kind === 'capture';
  if (
    needsLayerRedraw() ||
    params.cessionEditActiveRef.current ||
    Boolean(params.cessionPreviewRef.current) ||
    Boolean(params.ceasefirePreviewRef?.current) ||
    Boolean(params.abandonEditActiveRef?.current) ||
    (isCaptureRectDragging && msg.hasFactionChange !== false)
  ) {
    params.labelDirtyRef.current = true;
  }
  renderer.requestRender();
  if (msg.hasFactionChange !== false) {
    deps.scheduleLabelRecompute();
    const { myFid, remaining, trackedAllyIds } = getCoreSyncTargets(
      params.stateRef,
      params.stateRef.current
    );
    const coreSyncChangedIds =
      msg.coreQuotaFactionIds !== undefined
        ? msg.coreQuotaFactionIds
        : msg.changedFactionIds;
    const isProtectorateTabOpen =
      params.modalRef.current === 'faction' && Boolean(params.protectorateTabOpenRef?.current);
    if (
      shouldRefreshFactionsForCoreSync(myFid, remaining, coreSyncChangedIds, trackedAllyIds) ||
      params.modalRef.current === 'ranking' ||
      isProtectorateTabOpen
    ) {
      params.scheduleListFactions();
    }
  }
  deps.scheduleActiveInspectRefresh();
  params.scheduleMultiSelectPlanRef.current();
  if (params.cessionEditActiveRef.current) {
    params.scheduleAutoPaintSummaryRefreshRef.current();
  } else if (
    params.autoPaintEditActiveRef.current ||
    params.modalRef.current === 'autopaint'
  ) {
    const activeTargets =
      params.modalRef.current === 'autopaint'
        ? params.autoPaintModalTargetsRef?.current
        : (params.autoPaintDraftRef?.current?.targets ??
          params.stateRef.current.user?.auto_paint_targets);
    const dirtyRects =
      msg.dirtyRects && msg.dirtyRects.length > 0
        ? msg.dirtyRects
        : [{ minX: msg.minX, minY: msg.minY, maxX: msg.maxX, maxY: msg.maxY }];
    if (autoPaintTargetsIntersectDirtyRects(activeTargets, dirtyRects)) {
      params.scheduleAutoPaintSummaryRefreshRef.current();
    }
  }
  if (params.modalRef.current === 'logs' && msg.hasTerritoryLogChange !== false) {
    params.setLogsLiveSignal((n) => n + 1);
  }
}

/** Network Worker のメッセージ受信ハンドラを生成する */
export function createNetWorkerMessageHandler(
  deps: NetWorkerHandlerDeps,
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  processServerEvent: (e: any, wsGen?: number) => void
): (ev: MessageEvent) => void {
  const { params, renderer, logicWorker } = deps;
  const batchReconciler = createBatchCellReconciler(pickBatchCellReconcilerDeps(params));
  let activeWsConnSeq: number | null = null;
  let legacySessionWarningShown = false;
  const lastServerApSyncVersionRef: RefBox<number> = (deps.lastServerApSyncVersionRef ??= {
    current: 0,
  });
  return (ev: MessageEvent) => {
    const msg = ev.data;
    const curBuf = params.buffersRef.current;

    switch (msg.type) {
      case 'wsStatus':
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        if (typeof msg.wsConnSeq === 'number') {
          if (activeWsConnSeq !== null && msg.wsConnSeq < activeWsConnSeq) break;
          activeWsConnSeq = msg.wsConnSeq;
        }
        params.setWsConnected(msg.connected);
        if (msg.connected) {
          lastServerApSyncVersionRef.current = 0;
          if (params.wsDisconnectTimerRef.current !== null) {
            window.clearTimeout(params.wsDisconnectTimerRef.current);
            params.wsDisconnectTimerRef.current = null;
          }
          if (params.wsDisconnectToastShownRef.current) {
            params.wsDisconnectToastShownRef.current = false;
            params.addToast('サーバーに再接続しました', 'success');
          }
          const isWsReconnect = params.hasWsConnectedOnceRef.current;
          params.hasWsConnectedOnceRef.current = true;
          // 物理接続が新しくなるたびに本人照合完了まで操作を止め、旧接続の識別子を破棄する
          if (params.boardSyncedRef) params.boardSyncedRef.current = false;
          if (params.boardSyncConnSeqRef) params.boardSyncConnSeqRef.current = null;
          if (params.wsConnIdRef) params.wsConnIdRef.current = null;
          if (params.wsAuthIdentityRef) params.wsAuthIdentityRef.current = null;
          if (params.wsSessionIdentityRef) params.wsSessionIdentityRef.current = null;
          if (params.wsSubscribedKeyRef) params.wsSubscribedKeyRef.current = null;
          if (isWsReconnect) {
            // サーバー再起動でプロセス内 map_generation がリセットされても受理できるよう
            // 旧接続の残高・タイマー・保留通知・取得中 /me を失効させて現行残高を再取得する。
            // ユーザー初期化前の実切断でも当該接続で確実に再取得する。
            if (params.pendingUserEventsRef?.current.length) {
              params.pendingUserEventsRef.current = params.pendingUserEventsRef.current.filter(
                (item) => item.event?.type !== 'batch_discount_debt_updated'
              );
            }
            params.resetBatchDiscountDebtRef?.current();
            params.scheduleUserRefresh?.();
            params.setFactionRefreshSeq?.((n) => n + 1);
            if (params.stateRef.current.user !== null && params.seasonInitializedRef.current) {
              params.scheduleNotifReconnectFetch();
            }
          } else {
            // 初回接続確立時は接続前に取得した残高の盤面世代だけクリアし、
            // ユーザー未確定のケースも含めて接続後の最新残高を確実に再取得する
            params.resetBatchDiscountDebtRef?.current({ preserveDebt: true });
            params.scheduleUserRefresh?.();
          }
        } else {
          if (params.boardSyncedRef) params.boardSyncedRef.current = false;
          if (params.boardSyncConnSeqRef) params.boardSyncConnSeqRef.current = null;
          if (params.wsConnIdRef) params.wsConnIdRef.current = null;
          if (params.wsAuthIdentityRef) params.wsAuthIdentityRef.current = null;
          if (params.wsSessionIdentityRef) params.wsSessionIdentityRef.current = null;
          if (params.wsSubscribedKeyRef) params.wsSubscribedKeyRef.current = null;
          deps.resetEncirclementAdoptedBoardVersion?.();
          params.onlineCountFromWsRef.current = false;
          params.rejectAllBatchWaitersRef.current('サーバーとの接続が切断されました');
          if (params.hasWsConnectedOnceRef.current) {
            // 初回接続開始時の未接続通知ではなく、確立後の実切断時のみ残高と保留残高通知を失効させる
            if (params.pendingUserEventsRef?.current.length) {
              params.pendingUserEventsRef.current = params.pendingUserEventsRef.current.filter(
                (item) => item.event?.type !== 'batch_discount_debt_updated'
              );
            }
            params.resetBatchDiscountDebtRef?.current();
          }
          params.sentActionQueueRef.current = [];
          if (
            params.hasWsConnectedOnceRef.current &&
            !params.wsDisconnectToastShownRef.current &&
            params.wsDisconnectTimerRef.current === null
          ) {
            params.wsDisconnectTimerRef.current = window.setTimeout(() => {
              params.wsDisconnectTimerRef.current = null;
              params.wsDisconnectToastShownRef.current = true;
              params.addToast('サーバーとの接続が切れました。再接続しています…', 'error');
            }, 3000);
          }
        }
        break;
      case 'boardSyncStatus': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        if (typeof msg.wsConnSeq === 'number') {
          if (activeWsConnSeq !== null && msg.wsConnSeq < activeWsConnSeq) break;
          activeWsConnSeq = msg.wsConnSeq;
        }
        const curIdentity = params.wsSessionIdentityRef?.current ?? null;
        const connSeqMatches =
          typeof msg.wsConnSeq !== 'number' ||
          curIdentity?.wsConnSeq == null ||
          curIdentity.wsConnSeq === msg.wsConnSeq;
        const identityOk =
          !params.wsSessionIdentityRef ||
          (connSeqMatches &&
            matchesScreenIdentity(
              curIdentity,
              params.userInitializedRef.current,
              params.stateRef.current.user
            ));
        const synced = Boolean(msg.synced) && identityOk;
        if (params.boardSyncedRef) {
          params.boardSyncedRef.current = synced;
        }
        if (params.boardSyncConnSeqRef) {
          params.boardSyncConnSeqRef.current =
            synced && typeof msg.wsConnSeq === 'number' ? msg.wsConnSeq : null;
        }
        if (!synced) {
          params.rejectAllBatchWaitersRef.current('盤面を再同期中のため一括実行を中断しました');
        } else {
          params.scheduleMultiSelectPlanRef.current();
        }
        break;
      }
      case 'sizeMismatch': {
        const nextW = msg.boardWidth;
        const nextH = msg.boardHeight;
        if (params.timelapseModeRef.current) {
          // タイムラプス再生中はライブ盤面の最新サイズのみ記録し、終了時に再確保する
          params.timelapsePendingBoardSizeRef.current = { width: nextW, height: nextH };
        } else {
          deps.reallocateForBoardSize(nextW, nextH);
        }
        break;
      }
      case 'devSnapshotReady': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        const msgW = msg.boardWidth;
        const msgH = msg.boardHeight;
        if (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight) break;
        if (msg.devBytes && curBuf.devCells) {
          const arr = new Uint8Array(msg.devBytes);
          if (arr.byteLength !== curBuf.devCells.byteLength) break;
          curBuf.devCells.set(arr);
          const copy = arr.buffer.slice(0);
          logicWorker.postMessage(
            { type: 'devSnapshot', boardWidth: msgW, boardHeight: msgH, devBytes: copy },
            [copy]
          );
        }
        if (curBuf.devCells) {
          renderer.uploadDevFull(curBuf.devCells, msgW, msgH);
        }
        params.requestOverlayRedrawRef.current();
        deps.scheduleActiveInspectRefresh();
        if (params.stateRef.current.actionMode === 2) {
          params.scheduleMultiSelectPlanRef.current();
        }
        break;
      }
      case 'devDiff': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        const bw = msg.boardWidth;
        const bh = msg.boardHeight;
        if (bw !== curBuf.boardWidth || bh !== curBuf.boardHeight) break;
        if (msg.patchBytes && curBuf.devCells) {
          const view = new DataView(msg.patchBytes);
          const u8 = new Uint8Array(msg.patchBytes);
          const cnt = Math.min(msg.count ?? 0, Math.floor(msg.patchBytes.byteLength / 5));
          for (let i = 0; i < cnt; i++) {
            const pOff = i * 5;
            const x = view.getUint16(pOff, true);
            const y = view.getUint16(pOff + 2, true);
            if (x < bw && y < bh) {
              curBuf.devCells[y * bw + x] = u8[pOff + 4];
            }
          }
          logicWorker.postMessage(
            {
              type: 'patchDevFallback',
              boardWidth: bw,
              boardHeight: bh,
              count: cnt,
              patchBytes: msg.patchBytes,
            },
            [msg.patchBytes]
          );
        }
        if (curBuf.devCells) {
          renderer.uploadDevSubRect(
            curBuf.devCells,
            bw,
            bh,
            msg.minX,
            msg.minY,
            msg.maxX,
            msg.maxY
          );
        }
        params.requestOverlayRedrawRef.current();
        deps.scheduleActiveInspectRefresh();
        if (params.stateRef.current.actionMode === 2) {
          params.scheduleMultiSelectPlanRef.current();
        }
        break;
      }
      case 'snapshotReady': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        const msgW = msg.boardWidth;
        const msgH = msg.boardHeight;
        // Worker 側で非 SAB フォールバックが起きた場合も rawBytes/gpuBytes を優先処理して描画する
        if (msg.rawBytes && msg.gpuBytes) {
          if (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight) break;
          const rawArr = new Uint8Array(msg.rawBytes);
          const gpuArr = new Uint8Array(msg.gpuBytes);
          if (
            rawArr.byteLength !== curBuf.rawCells.byteLength ||
            gpuArr.byteLength !== curBuf.gpuTex.byteLength
          ) {
            break;
          }
          curBuf.sabEnabled = false;
          curBuf.ctrl = undefined;
          curBuf.rawCells.set(rawArr);
          const expectedReq = params.stateRef.current.season?.game_rules?.assimilation_required_ticks ?? 10;
          const expectedMaxLayers = params.stateRef.current.season?.game_rules?.max_layers ?? MAX_LAYERS;
          if (
            msg.assimilationRequiredTicks !== expectedReq ||
            msg.maxLayers !== expectedMaxLayers
          ) {
            packAllCellsToRgba8ui(
              curBuf.rawCells,
              curBuf.gpuTex,
              curBuf.boardWidth,
              expectedReq,
              expectedMaxLayers,
              curBuf.boardHeight
            );
          } else {
            curBuf.gpuTex.set(gpuArr);
          }
          curBuf.fallbackRev = (curBuf.fallbackRev ?? 0) + 1;
          curBuf.terrainRev = (curBuf.terrainRev ?? 0) + 1;
          renderer.uploadFullBoard(curBuf.gpuTex, msgW, curBuf.ctrl, msgH);
          params.labelDirtyRef.current = true;
          deps.clearScheduledLabelRecompute();
          deps.clearLabelFailRetry();
          params.labelFailRetryCountRef.current = 0;
          deps.labelsStaleRef.current = false;
          params.boardLabelVersionRef.current += 1;
          deps.inFlightLabelBoardVersionRef.current = params.boardLabelVersionRef.current;
          params.labelRecomputeInFlightRef.current = true;
          const labelGen = ++params.labelGenRef.current;
          logicWorker.postMessage(
            {
              type: 'init',
              boardWidth: msgW,
              boardHeight: msgH,
              rawCellsBuffer: msg.rawBytes,
              ctrlBuffer: undefined,
              labelGen,
            },
            [msg.rawBytes]
          );
          if (curBuf.devCells && curBuf.devCells.byteLength === msgW * msgH) {
            renderer.uploadDevFull(curBuf.devCells, msgW, msgH);
          }
        } else if (curBuf.sabEnabled) {
          curBuf.terrainRev = (curBuf.terrainRev ?? 0) + 1;
          renderer.uploadFullBoard(curBuf.gpuTex, msgW, curBuf.ctrl, msgH);
          if (curBuf.devCells && curBuf.devCells.byteLength === msgW * msgH) {
            renderer.uploadDevFull(curBuf.devCells, msgW, msgH);
          }
          params.labelDirtyRef.current = true;
          // 初回読み込み時は自勢力ジャンプ（Hキー）やランキングジャンプ用に常にラベルを計算する
          deps.clearScheduledLabelRecompute();
          deps.clearLabelFailRetry();
          params.labelFailRetryCountRef.current = 0;
          deps.labelsStaleRef.current = false;
          params.boardLabelVersionRef.current += 1;
          deps.inFlightLabelBoardVersionRef.current = params.boardLabelVersionRef.current;
          params.labelRecomputeInFlightRef.current = true;
          const labelGen = ++params.labelGenRef.current;
          logicWorker.postMessage({ type: 'invalidateSabCache', resetTerrain: true });
          logicWorker.postMessage({ type: 'recomputeLabels', labelGen });
        } else {
          break;
        }
        const isAuthoritativeSnapshot = msg.authoritative !== false;
        const snapBufferGen = msg.bufferGen ?? params.bufferGenRef.current;
        batchReconciler.noteSnapshot(msg.snapshotGen, msg.boardVersion, msg.wsConnSeq);
        if (isAuthoritativeSnapshot) {
          params.encirclementTicksMapRef.current = new Map();
          if (params.supplyCutTicksMapRef) {
            params.supplyCutTicksMapRef.current = new Map();
          }
          if (params.encirclementActiveMapRef) {
            params.encirclementActiveMapRef.current = new Map();
          }
          if (params.encirclementVersionRef) {
            params.encirclementVersionRef.current += 1;
          }
          deps.noteEncirclementSnapshotVersion?.(
            msg.boardVersion,
            msg.wsConnSeq,
            true,
            snapBufferGen
          );
          deps.scheduleJitteredEncirclementTicksRefresh(true);
        } else {
          deps.noteEncirclementSnapshotVersion?.(
            msg.boardVersion,
            msg.wsConnSeq,
            false,
            snapBufferGen
          );
        }
        batchReconciler.reconcile(curBuf, true);
        params.notifyMinimapListeners();
        params.setBoardLoaded(true);
        params.labelDirtyRef.current = true;
        renderer.requestRender();
        params.refreshActiveInspectRef.current();
        params.scheduleMultiSelectPlanRef.current();
        if (params.autoPaintEditActiveRef.current || params.modalRef.current === 'autopaint') {
          params.scheduleAutoPaintSummaryRefreshRef.current();
        }
        if (!deps.initialUrlFocusedRef.current) {
          deps.initialUrlFocusedRef.current = true;
          const urlParams = new URLSearchParams(window.location.search);
          const px = Number(urlParams.get('x'));
          const py = Number(urlParams.get('y'));
          const pz = Number(urlParams.get('z'));
          if (urlParams.has('x') && urlParams.has('y') && Number.isFinite(px) && Number.isFinite(py)) {
            const targetZoom = Number.isFinite(pz) && pz > 0 ? pz : undefined;
            renderer.focusOn(px + 0.5, py + 0.5, targetZoom);
          }
        }
        break;
      }
      case 'dirtyRect': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        const msgW = msg.boardWidth;
        const msgH = msg.boardHeight;
        if (msgW && (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight)) break;
        const preserveEncirclementTicks =
          !msg.repackOnly && Boolean(deps.shouldSkipEncirclementPruning?.(msg.boardVersion));
        const prevEncSize = params.encirclementTicksMapRef.current.size;
        const prevEncRef = params.encirclementTicksMapRef.current;
        const syncRes = reconcileSabDirtyRectEncirclement(
          params.encirclementTicksMapRef.current,
          curBuf.sabEnabled,
          curBuf.boardWidth,
          msg.dirtyCells,
          msg.writtenSeq,
          Boolean(msg.repackOnly),
          curBuf.boardHeight,
          preserveEncirclementTicks,
          msg.boardVersion,
          params.encirclementActiveMapRef?.current
        );
        params.encirclementTicksMapRef.current = syncRes.nextTicksMap;
        if (params.encirclementActiveMapRef && syncRes.nextActiveMap !== undefined) {
          params.encirclementActiveMapRef.current = syncRes.nextActiveMap;
        }
        let supplyCutChanged = false;
        if (
          !msg.repackOnly &&
          !preserveEncirclementTicks &&
          params.supplyCutTicksMapRef &&
          params.supplyCutTicksMapRef.current.size > 0
        ) {
          const scMap = params.supplyCutTicksMapRef.current;
          if (msg.dirtyCells instanceof ArrayBuffer) {
            const dirtyBytes = new Uint8Array(msg.dirtyCells);
            const dirtyCount = Math.floor(dirtyBytes.byteLength / 12);
            const dirtyView = new DataView(msg.dirtyCells);
            for (let i = 0; i < dirtyCount; i++) {
              const recOff = i * 12;
              const x = dirtyView.getUint16(recOff, true);
              const y = dirtyView.getUint16(recOff + 2, true);
              if (x >= curBuf.boardWidth || y >= curBuf.boardHeight) continue;
              const idx = y * curBuf.boardWidth + x;
              if (pruneEncirclementTicksOnCellBytes(scMap, idx, dirtyBytes, recOff + 4)) {
                supplyCutChanged = true;
              }
            }
          } else if (curBuf.sabEnabled) {
            params.supplyCutTicksMapRef.current = new Map();
            supplyCutChanged = true;
          }
        }
        if (
          syncRes.nextTicksMap !== prevEncRef ||
          syncRes.nextTicksMap.size !== prevEncSize ||
          syncRes.activeMapChanged ||
          supplyCutChanged
        ) {
          if (params.encirclementVersionRef) {
            params.encirclementVersionRef.current += 1;
          }
          params.labelDirtyRef.current = true;
        }
        if (!msg.repackOnly) {
          const overflow =
            Boolean(msg.encirclementInvalidatedOverflow) ||
            (curBuf.sabEnabled && !(msg.dirtyCells instanceof ArrayBuffer));
          let invalidatedCells: number[] | undefined = Array.isArray(
            msg.encirclementInvalidatedCells
          )
            ? msg.encirclementInvalidatedCells
            : undefined;
          if (!overflow && invalidatedCells === undefined && msg.dirtyCells instanceof ArrayBuffer) {
            const dirtyCount = Math.floor(msg.dirtyCells.byteLength / 12);
            const dirtyView = new DataView(msg.dirtyCells);
            invalidatedCells = [];
            for (let i = 0; i < dirtyCount; i++) {
              const x = dirtyView.getUint16(i * 12, true);
              const y = dirtyView.getUint16(i * 12 + 2, true);
              if (x < curBuf.boardWidth && y < curBuf.boardHeight) {
                invalidatedCells.push(y * curBuf.boardWidth + x);
              }
            }
          }
          deps.noteEncirclementDiffVersion?.(msg.boardVersion, invalidatedCells, overflow);
        }
        const activeOnlySiegeMode =
          (params.stateRef.current.season.game_rules?.encirclement_capture_ticks ?? 1) === 0 &&
          (params.stateRef.current.season.cost_config?.encirclement_attack_discount_pct ?? 0) > 0;
        if (
          syncRes.needsEncirclementRefresh ||
          (!msg.repackOnly && !preserveEncirclementTicks && activeOnlySiegeMode)
        ) {
          deps.scheduleJitteredEncirclementTicksRefresh();
        }
        if (params.logicWorkerRef.current && syncRes.logicMessage) {
          if (syncRes.logicMessage.type === 'patchSabDirty') {
            params.logicWorkerRef.current.postMessage(syncRes.logicMessage, [
              syncRes.logicMessage.dirtyCells,
            ]);
          } else {
            params.logicWorkerRef.current.postMessage(syncRes.logicMessage);
          }
        }
        batchReconciler.noteDiff(msg.boardVersion);
        batchReconciler.reconcile(curBuf);
        finalizeDirtyRectUpdate(deps, curBuf, msg);
        break;
      }
      case 'dirtyRectFallback': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        const msgW = msg.boardWidth;
        const msgH = msg.boardHeight;
        if (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight) break;
        const patchBuf = msg.patchBytes as ArrayBuffer | undefined;
        const count = Number(msg.count ?? 0);
        if (!patchBuf || count <= 0 || patchBuf.byteLength < count * FALLBACK_PATCH_STRIDE) {
          break;
        }
        const bw = curBuf.boardWidth;
        const bh = curBuf.boardHeight;
        const expectedReq =
          params.stateRef.current.season?.game_rules?.assimilation_required_ticks ?? 10;
        const expectedMaxLayers =
          params.stateRef.current.season?.game_rules?.max_layers ?? MAX_LAYERS;
        const needsRepack =
          msg.assimilationRequiredTicks !== expectedReq ||
          msg.maxLayers !== expectedMaxLayers;
        const preserveEncirclementTicks = Boolean(
          deps.shouldSkipEncirclementPruning?.(msg.boardVersion)
        );
        const view = new DataView(patchBuf);
        const bytes = new Uint8Array(patchBuf);
        const computedInvalidatedCells: number[] | null = Array.isArray(
          msg.encirclementInvalidatedCells
        )
          ? null
          : [];
        for (let i = 0; i < count; i++) {
          const off = i * FALLBACK_PATCH_STRIDE;
          const x = view.getUint16(off, true);
          const y = view.getUint16(off + 2, true);
          if (x >= bw || y >= bh) continue;
          const cellIdx = y * bw + x;
          if (computedInvalidatedCells !== null) {
            const oldOff = cellIdx * CELL_BYTES;
            const oldLand = curBuf.rawCells[oldOff] & 1;
            const oldCore = curBuf.rawCells[oldOff + 3] & 1;
            const oldFid = curBuf.rawCells[oldOff + 4] | (curBuf.rawCells[oldOff + 5] << 8);
            const newLand = bytes[off + 4] & 1;
            const newCore = bytes[off + 4 + 3] & 1;
            const newFid = bytes[off + 4 + 4] | (bytes[off + 4 + 5] << 8);
            if (oldLand !== newLand || oldFid !== newFid || (!oldCore && newCore)) {
              computedInvalidatedCells.push(cellIdx);
            }
          }
          for (let j = 0; j < CELL_BYTES; j++) curBuf.rawCells[cellIdx * CELL_BYTES + j] = bytes[off + 4 + j];
          if (needsRepack) {
            packCellToRgba8ui(
              curBuf.rawCells,
              cellIdx,
              curBuf.gpuTex,
              expectedReq,
              expectedMaxLayers
            );
          } else {
            for (let j = 0; j < 4; j++) curBuf.gpuTex[cellIdx * 4 + j] = bytes[off + 12 + j];
          }
          if (!preserveEncirclementTicks) {
            const prunedTicks = pruneEncirclementTicksOnCellBytes(
              params.encirclementTicksMapRef.current,
              cellIdx,
              bytes,
              off + 4
            );
            const prunedActive = pruneEncirclementActiveOnCellBytes(
              params.encirclementActiveMapRef?.current,
              cellIdx,
              bytes,
              off + 4
            );
            const prunedSupplyCut = params.supplyCutTicksMapRef
              ? pruneEncirclementTicksOnCellBytes(
                  params.supplyCutTicksMapRef.current,
                  cellIdx,
                  bytes,
                  off + 4
                )
              : false;
            if (prunedTicks || prunedActive || prunedSupplyCut) {
              if (params.encirclementVersionRef) {
                params.encirclementVersionRef.current += 1;
              }
              params.labelDirtyRef.current = true;
            }
          }
        }
        deps.noteEncirclementDiffVersion?.(
          msg.boardVersion,
          computedInvalidatedCells ?? msg.encirclementInvalidatedCells,
          Boolean(msg.encirclementInvalidatedOverflow)
        );
        const activeOnlySiegeMode =
          (params.stateRef.current.season.game_rules?.encirclement_capture_ticks ?? 1) === 0 &&
          (params.stateRef.current.season.cost_config?.encirclement_attack_discount_pct ?? 0) > 0;
        if (!preserveEncirclementTicks && activeOnlySiegeMode && count > 0) {
          deps.scheduleJitteredEncirclementTicksRefresh();
        }
        curBuf.fallbackRev = (curBuf.fallbackRev ?? 0) + 1;
        logicWorker.postMessage(
          {
            type: 'patchFallback',
            boardWidth: bw,
            boardHeight: bh,
            count,
            patchBytes: patchBuf,
            ...(msg.boardVersion !== undefined ? { boardVersion: msg.boardVersion } : {}),
            ...(preserveEncirclementTicks ? { preserveEncirclementTicks: true } : {}),
          },
          [patchBuf]
        );
        batchReconciler.noteDiff(msg.boardVersion);
        batchReconciler.reconcile(curBuf);
        finalizeDirtyRectUpdate(deps, curBuf, msg);
        break;
      }
      case 'actionResult': {
        const dequeued = dequeueActionResult(
          params.sentActionQueueRef.current,
          msg.wsGen,
          params.wsGenRef.current,
          msg.wsConnSeq,
          params.boardSyncConnSeqRef?.current
        );
        if (dequeued.ignored) break;
        params.sentActionQueueRef.current = dequeued.nextQueue;
        const sent = dequeued.sent;
        const pendingCell = sent?.wasBatch
          ? params.unknownBatchCellsRef?.current.get(`${sent.x},${sent.y}`)
          : undefined;
        if (pendingCell && (pendingCell.actionId !== sent?.id || pendingCell.wsGen !== msg.wsGen)) {
          break;
        }
        const targetFid = sent?.warTargetFactionId;
        if (msg.status === STATUS_OK && targetFid && msg.targetFaction !== targetFid) {
          const cur = params.stateRef.current;
          const myFid = cur.user?.faction_id ?? 0;
          const diplomacy = addWarToDiplomacy(cur.diplomacy, myFid, targetFid);
          // war_declared が先着した場合は進行中の外交同期を維持する
          if (diplomacy !== cur.diplomacy) {
            params.diplomacyGenRef.current += 1;
            params.stateRef.current = { ...cur, diplomacy };
            params.setDiplomacy((prev) => addWarToDiplomacy(prev, myFid, targetFid));
            params.scheduleDiplomacyRefreshNow();
          }
        }
        const batchWaiter = takeBatchActionWaiter(
          params.batchActionWaitersRef.current,
          dequeued.batchActionId
        );
        // 再同期や描画喪失で待機側だけ中断された一括送信の遅延応答は、
        // 単発確認モーダルや単発エラーに化けさせず AP 同期と安全な選択更新だけ行う。
        const isDetachedBatch = Boolean(sent?.wasBatch && !batchWaiter);
        const msgApVersion =
          typeof msg.apVersion === 'number' && Number.isFinite(msg.apVersion) && msg.apVersion > 0
            ? msg.apVersion
            : null;
        const needsApRefresh = Boolean(sent?.crossedTick || sent?.needsApRefresh);
        const syncApFromActionResult = (ap: number) => {
          if (msgApVersion !== null) {
            if (msgApVersion <= lastServerApSyncVersionRef.current) {
              // 別タブのより新しい確定版が先に反映済みのため、古い応答値で上書きしない
              if (sent?.crossedTick) {
                params.scheduleUserRefresh();
              }
              return;
            }
            lastServerApSyncVersionRef.current = msgApVersion;
            if (needsApRefresh) {
              params.scheduleUserRefresh();
            } else {
              params.syncUserAp(ap);
            }
            return;
          }
          // 旧サーバー応答で版が欠落し、既に他タブ通知を受信済みなら順序不明のため /me で再照合する
          if (needsApRefresh || lastServerApSyncVersionRef.current > 0) {
            params.scheduleUserRefresh();
          } else {
            params.syncUserAp(ap);
          }
        };
        const isStaleApResult =
          (msgApVersion !== null && msgApVersion <= lastServerApSyncVersionRef.current) ||
          (msgApVersion === null && lastServerApSyncVersionRef.current > 0);
        const effectiveBatchAp =
          needsApRefresh || isStaleApResult
            ? (params.stateRef.current.user?.ap ?? msg.ap)
            : msg.ap;
        if ((dequeued.timedOut || isDetachedBatch) && sent) {
          syncApFromActionResult(msg.ap);
          if (msg.status === STATUS_OK) {
            if (sent.mode !== 1) {
              params.scheduleListFactions(true);
            }
            params.onActionApplied();
          }
          batchReconciler.reconcileDelayedActionResult({
            status: msg.status,
            sent,
            pendingCell,
            buf: curBuf,
            snapshotGen: msg.snapshotGen,
            boardVersion: msg.boardVersion,
            wsConnSeq: msg.wsConnSeq,
            appliedOwner: msg.appliedOwner,
            appliedLayers: msg.appliedLayers,
          });
          break;
        }
        if (msg.status === STATUS_WAR_CONFIRM) {
          syncApFromActionResult(msg.ap);
          if (batchWaiter) {
            batchWaiter({
              kind: 'war_confirm',
              ap: effectiveBatchAp,
              targetFaction: msg.targetFaction,
              costAp: msg.costAp,
              message: msg.message ?? '',
            });
            break;
          }
          const curGlLossSeq = params.glContextLossSeqRef?.current;
          const curLiveViewGen = params.liveViewGenRef?.current;
          if (
            isGlContextBlocked(params.glContextStatusRef?.current) ||
            (curGlLossSeq !== undefined &&
              sent?.glLossSeq !== undefined &&
              sent.glLossSeq !== curGlLossSeq) ||
            params.timelapseModeRef?.current ||
            (curLiveViewGen !== undefined &&
              sent?.liveViewGen !== undefined &&
              sent.liveViewGen !== curLiveViewGen)
          ) {
            // 描画喪失前・喪失中やタイムラプス中・旧表示世代の単発送信に対する遅延 WAR_CONFIRM は FIFO・AP 同期のみ行いモーダルを再生成しない
            break;
          }
          playNoticeSound();
          const cur = params.stateRef.current;
          const hi = params.hoverInfoRef.current;
          const serverCost =
            typeof msg.costAp === 'number' && msg.costAp > 0 ? msg.costAp : undefined;
          params.setPendingWar({
            x: sent?.x ?? hi?.x ?? 0,
            y: sent?.y ?? hi?.y ?? 0,
            mode: sent?.mode ?? cur.actionMode,
            colorId: sent?.colorId ?? cur.selectedColorId,
            targetFactionId: msg.targetFaction,
            actorFactionId: cur.user?.faction_id ?? undefined,
            costAp: serverCost ?? (sent?.costKnown ? sent.costAp : hi?.costAp) ?? 1,
            ...(curLiveViewGen !== undefined ? { liveViewGen: curLiveViewGen } : {}),
          });
        } else if (msg.status === STATUS_ERROR) {
          syncApFromActionResult(msg.ap);
          if (batchWaiter) {
            batchWaiter({
              kind: 'error',
              ap: effectiveBatchAp,
              costAp: msg.costAp,
              message: msg.message ?? '操作に失敗しました',
            });
            break;
          }
          if (msg.message) {
            params.addToast(formatApInText(msg.message), 'error');
          }
        } else if (msg.status === STATUS_OK) {
          const curLiveViewGen = params.liveViewGenRef?.current;
          const suppressLiveEffects =
            Boolean(params.timelapseModeRef?.current) ||
            (curLiveViewGen !== undefined &&
              sent?.liveViewGen !== undefined &&
              sent.liveViewGen !== curLiveViewGen);
          const prevUser = params.stateRef.current.user;
          const prevAp = prevUser?.ap ?? 0;
          // サーバーから返却された確定消費 AP を優先使用する（0 AP の包囲割引差分ステップも含む）
          const confirmedCost =
            typeof msg.costAp === 'number' && msg.costAp >= 0 ? msg.costAp : undefined;
          if (!suppressLiveEffects) {
            if (sent?.mode === 1) {
              playRecolorSound();
            } else {
              playPaintSound();
            }
            if (sent) {
              const factionColorId =
                params.stateRef.current.factions.find((f) => f.id === prevUser?.faction_id)?.color_id ??
                sent.colorId;
              const fxColorId = sent.mode === 1 || sent.mode === 2 ? sent.colorId : factionColorId;
              const displayCost =
                confirmedCost ?? (sent.costKnown ? sent.costAp : Math.max(0, prevAp - msg.ap));
              params.fxListRef.current.push({
                x: sent.x,
                y: sent.y,
                text: (sent.mode === 0 || sent.mode === 2) && displayCost > 0 ? `-${formatAp(displayCost)} AP` : '',
                color: PALETTE_HEX[fxColorId & 0xff] ?? '#fde047',
                startedAt: performance.now(),
              });
              renderer.requestRender();
            }
          }
          if (sent?.mode === 1 || sent?.mode === 2) {
            params.recordRecentColor(sent.colorId);
          }
          syncApFromActionResult(msg.ap);
          if (!batchWaiter && sent?.mode !== 1) {
            params.scheduleListFactions(true);
          }
          params.onActionApplied();
          if (params.modalRef.current === 'logs' && sent?.mode !== 1) {
            params.setLogsLiveSignal((n) => n + 1);
          }
          if (batchWaiter) {
            batchWaiter({
              kind: 'ok',
              ap: effectiveBatchAp,
              costAp: msg.costAp,
              ...(typeof msg.boardVersion === 'number' && Number.isFinite(msg.boardVersion)
                ? { boardVersion: msg.boardVersion }
                : {}),
              ...(typeof msg.appliedOwner === 'number' ? { appliedOwner: msg.appliedOwner } : {}),
              ...(typeof msg.appliedLayers === 'number' ? { appliedLayers: msg.appliedLayers } : {}),
            });
          }
        }
        break;
      }
      case 'tickSync': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        const curWsGen = msg.wsGen ?? params.wsGenRef.current;
        const subKey = `${curWsGen}:${typeof msg.wsConnSeq === 'number' ? msg.wsConnSeq : 0}`;
        const isInitialTickSync = params.wsSubscribedKeyRef
          ? params.wsSubscribedKeyRef.current !== subKey
          : params.receivedInitialTickSyncWsGenRef.current !== curWsGen;
        params.receivedInitialTickSyncWsGenRef.current = curWsGen;
        if (params.wsSubscribedKeyRef) {
          params.wsSubscribedKeyRef.current = subKey;
        }
        const seasonChanged =
          params.knownSeasonIdRef.current !== null && params.knownSeasonIdRef.current !== msg.seasonId;
        if (seasonChanged) {
          params.clearSeasonNotificationsState();
        }
        if (!isInitialTickSync || seasonChanged) {
          for (const pending of params.sentActionQueueRef.current) {
            pending.crossedTick = true;
          }
        }
        params.seasonStatusGenRef.current += 1;
        params.seasonInitializedRef.current = true;
        params.updateSeasonState((prev) => ({
          ...prev,
          phase: msg.phase,
          tick_number: msg.tickNumber,
          next_tick_unix: msg.nextTickUnix,
          season_id: msg.seasonId,
          ...(prev.phase !== msg.phase || prev.season_id !== msg.seasonId
            ? { season_end_unix: undefined, next_season_start_unix: undefined }
            : {}),
        }));
        if (params.userInitializedRef.current) {
          params.hydrateNotificationsIfReady(params.stateRef.current.user?.id ?? null, msg.seasonId);
        }
        params.syncPhaseAndNotify(msg.phase, msg.seasonId);
        if (typeof msg.ap === 'number' && msg.ap !== AP_UNCHANGED) {
          // 既に版付き AP 更新を受信済みの場合は、版を持たない tickSync の残高で巻き戻さない
          if (!isInitialTickSync || lastServerApSyncVersionRef.current <= 0) {
            params.syncUserAp(msg.ap);
          }
        } else if (
          isInitialTickSync &&
          params.wsAuthIdentityRef &&
          params.wsAuthIdentityRef.current?.wsGen !== curWsGen
        ) {
          params.wsAuthIdentityRef.current = {
            wsGen: curWsGen,
            userId: null,
            logoutId: null,
          };
        }
        // WS購読開始（初回 tickSync）より前の HTTP 取得だけでは完了扱いにせず、
        // 購読開始後に発行済みの取得がある場合だけ再利用する
        const refreshedAfterSubscribe =
          params.lastRefreshStartedSubscribedKeyRef !== undefined &&
          params.lastRefreshStartedSubscribedKeyRef.current === subKey &&
          (params.inFlightRefreshRef.current !== null ||
            Date.now() - params.lastRefreshAtRef.current < 5000);
        if (!(isInitialTickSync && !seasonChanged && refreshedAfterSubscribe)) {
          params.scheduleJitteredMetadataRefresh();
        }
        if (params.modalRef.current === 'logs') {
          params.setLogsLiveSignal((n) => n + 1);
        }
        break;
      }
      case 'serverEvent': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        const e = msg.event;
        const privateNotice = PRIVATE_DIPLOMACY_NOTICES.has(e?.type);
        if ((privateNotice || e?.type === 'alliance_request_notice') && activeWsConnSeq !== null &&
            msg.wsConnSeq !== activeWsConnSeq) break;
        // 本文のある個人宛て通知は受信セッションに限定し、本人を確認できない場合は履歴から復元する。
        const recipient = privateNotice ? params.wsSessionIdentityRef?.current : null;
        if (privateNotice && (!recipient?.userId || !recipient.logoutId ||
            recipient.wsGen !== params.wsGenRef.current ||
            (recipient.wsConnSeq !== null && recipient.wsConnSeq !== msg.wsConnSeq) ||
            (params.userInitializedRef.current && !matchesScreenIdentity(recipient, true, params.stateRef.current.user)))) {
          if (params.stateRef.current.user?.logout_id) params.scheduleNotifReconnectFetch();
          break;
        }
        if (e && e.type === 'ws_session_ready') {
          if (typeof msg.wsConnSeq === 'number') {
            if (activeWsConnSeq !== null && msg.wsConnSeq < activeWsConnSeq) break;
            if (activeWsConnSeq !== null && msg.wsConnSeq > activeWsConnSeq) {
              lastServerApSyncVersionRef.current = 0;
            }
            activeWsConnSeq = msg.wsConnSeq;
          }
          if (params.wsConnIdRef) {
            params.wsConnIdRef.current = typeof e.conn_id === 'number' ? e.conn_id : null;
          }
          const parsedIdentity = parseWsSessionReadyIdentityPayload(e);
          const isLegacyWithoutIdentity =
            parsedIdentity === null && !('user_id' in e) && !('logout_id' in e);
          if (params.wsAuthIdentityRef) {
            params.wsAuthIdentityRef.current = parsedIdentity
              ? {
                  wsGen: msg.wsGen ?? params.wsGenRef.current,
                  userId: parsedIdentity.userId,
                  logoutId: parsedIdentity.logoutId,
                }
              : {
                  wsGen: msg.wsGen ?? params.wsGenRef.current,
                  userId: null,
                  logoutId: null,
                  unverifiedLegacy: true,
                };
          }
          const nextIdentity: WsSessionIdentityState | null = parsedIdentity
            ? {
                wsGen: msg.wsGen ?? params.wsGenRef.current,
                wsConnSeq: typeof msg.wsConnSeq === 'number' ? msg.wsConnSeq : null,
                userId: parsedIdentity.userId,
                logoutId: parsedIdentity.logoutId,
              }
            : null;
          if (params.wsSessionIdentityRef) {
            params.wsSessionIdentityRef.current = nextIdentity;
          }
          if (parsedIdentity === null) {
            // 本人情報項目がない旧形式や不正応答はゲスト扱いせず、操作不可を維持して互換性・再読込案内へ移す
            if (params.boardSyncedRef) params.boardSyncedRef.current = false;
            if (params.boardSyncConnSeqRef) params.boardSyncConnSeqRef.current = null;
            params.rejectAllBatchWaitersRef.current(
              'サーバーとのセッション互換性を確認できないため一括実行を中断しました'
            );
            if (!legacySessionWarningShown) {
              legacySessionWarningShown = true;
              params.addToast(
                isLegacyWithoutIdentity
                  ? 'サーバーとの互換性を確認できないため操作できません。ページを再読み込みしてください'
                  : 'セッションの本人確認に失敗しました。ページを再読み込みしてください',
                'error'
              );
            }
          } else {
            legacySessionWarningShown = false;
            if (
              params.userInitializedRef?.current &&
              !matchesScreenIdentity(nextIdentity, true, params.stateRef?.current?.user ?? null)
            ) {
              // 画面の本人・セッションと WS の実セッションが一致しない場合は塗りを止め、本人情報と画面を再同期する
              if (params.boardSyncedRef) params.boardSyncedRef.current = false;
              params.rejectAllBatchWaitersRef.current(
                'セッションまたは本人が切り替わったため一括実行を中断しました'
              );
              params.scheduleUserRefresh?.();
            }
          }
          break;
        }
        if (e && e.type === 'session_revoked') {
          if (typeof msg.wsConnSeq === 'number' && activeWsConnSeq !== null && msg.wsConnSeq < activeWsConnSeq) {
            break;
          }
          const revokedWsGen = msg.wsGen ?? params.wsGenRef.current;
          if (params.wsAuthIdentityRef) {
            params.wsAuthIdentityRef.current = {
              wsGen: revokedWsGen,
              userId: null,
              logoutId: null,
            };
          }
          if (params.wsSessionIdentityRef) {
            params.wsSessionIdentityRef.current = {
              wsGen: revokedWsGen,
              wsConnSeq: typeof msg.wsConnSeq === 'number' ? msg.wsConnSeq : null,
              userId: null,
              logoutId: null,
            };
          }
        }
        if (e && e.type === 'hourly_tick') {
          for (const pending of params.sentActionQueueRef.current) {
            pending.crossedTick = true;
          }
          // Tick確定時のAP版を受理済み版へ単調反映し、/me再取得を妨げずに古い別タブap_syncedでの巻き戻りを防ぐ
          const tickApVer =
            typeof e.ap_version === 'number' && Number.isFinite(e.ap_version) && e.ap_version > 0
              ? e.ap_version
              : null;
          if (tickApVer !== null && tickApVer > lastServerApSyncVersionRef.current) {
            lastServerApSyncVersionRef.current = tickApVer;
          }
        }
        if (
          !params.userInitializedRef.current &&
          e &&
          typeof e.type === 'string' &&
          USER_DEPENDENT_EVENT_TYPES.has(e.type)
        ) {
          if (params.pendingUserEventsRef.current.length < 50) {
            params.pendingUserEventsRef.current.push({
              event: e,
              wsGen: msg.wsGen,
              ...(recipient ? { recipient } : {}),
              queuedAtMs: Date.now(),
              ...(params.notifSeqRef ? { queuedSeq: ++params.notifSeqRef.current } : {}),
            });
          }
          break;
        }
        processServerEvent(e, msg.wsGen);
        break;
      }
      case 'actionSendFailed': {
        const removed = removeFailedActionFromQueue(
          params.sentActionQueueRef.current,
          msg.wsGen,
          params.wsGenRef.current,
          msg.actionId,
          msg.wsConnSeq,
          params.boardSyncConnSeqRef?.current
        );
        if (removed.ignored) break;
        params.sentActionQueueRef.current = removed.nextQueue;
        const waiter = takeBatchActionWaiter(
          params.batchActionWaitersRef.current,
          removed.failedBatchId
        );
        if (waiter) {
          waiter({
            kind: 'send_failed',
            message: msg.message ?? '操作送信に失敗しました',
          });
          break;
        }
        params.addToast(msg.message, 'error');
        break;
      }
      case 'batchEndSendFailed': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        const effectiveWsGen = msg.wsGen ?? params.wsGenRef.current;
        if (params.onBatchEndSendFailedRef?.current) {
          params.onBatchEndSendFailedRef.current(msg.batchId, effectiveWsGen);
        } else {
          params.scheduleUserRefresh?.();
        }
        break;
      }
      case 'error':
        params.addToast(msg.message, 'error');
        break;
    }
  };
}

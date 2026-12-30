import { conferenceChanged } from '../../../shared/conferenceSync';
import { noteDevelopmentSequence } from '../../../shared/developmentSequence';
import { beginMapDevelopment, noteMapDevelopment } from '../../../renderer/mapDevelopment';
import { inspectContexts } from './inspectSync';
import { isAtWarInDiplomacy } from '../serverEvent/helpers';
import { boardChanges, emit, level, restoreSupply, tint } from '../../mapEffects';
import { LAYER_HEATMAP_VALUE_MIN_ZOOM } from '../../../shared/layerHeatmap';
import { autoPaintTargetsIntersectDirtyRects } from '../../../shared/autoPaint';
import { pendingSupportQuotas, resolveSupport } from '../../../shared/diplomacy';
import { BoardGLRenderer } from '../../../renderer/glRenderer';
import { formatAp, formatApInText } from '../../../shared/apFormat';
import {
  type EncirclementTicksMap,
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
  scheduleJitteredEncirclementTicksRefresh: (reset?: boolean, urgent?: boolean, boardVersion?: number) => void;
  noteEncirclementSnapshotVersion?: (
    boardVersion?: number,
    wsConnSeq?: number,
    authoritativeOrBufferGen?: boolean | number,
    bufferGen?: number
  ) => void;
  noteCoreLabel?: (version?: number) => void;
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
      changeFactionDisplay: params.changeFactionDisplay,
      listFactionsGenRef: params.listFactionsGenRef,
      pendingFactionsRef: params.pendingFactionsRef,
      listFactionsFailedRef: params.listFactionsFailedRef,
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
      cancelPendingDetail: params.cancelPendingDetail,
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
      cancelPendingMetadataRefresh: () => {
        // ライフサイクル通知で旧盤面を破棄する。本人情報だけの失効とは区別する。
        params.noteFactionBoard?.(undefined);
        params.cancelPendingMetadataRefresh();
      },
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
      setPointRefreshSeq: params.setPointRefreshSeq,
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
      ? resolveSupport(cur.diplomacy, myFid)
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
    recolorOnly?: boolean;
    colorLayersOnly?: boolean;
    bufferGen?: number;
    boardVersion?: number;
    boardWidth?: number;
    boardHeight?: number;
    gpuDirtyRects?: Array<{ minX: number; minY: number; maxX: number; maxY: number }>;
    numeric?: number;
    dirtyRects?: Array<{ minX: number; minY: number; maxX: number; maxY: number; numeric?: number }>;
    minX: number;
    minY: number;
    maxX: number;
    maxY: number;
    writtenSeq?: number;
    hasFactionChange?: boolean;
    hasTerrainChange?: boolean;
    repackOnly?: boolean;
    hasMinimapChange?: boolean;
    ownerRects?: [number, number, number, number][];
    layerRects?: [number, number, number, number][];
    layerBounds?: [number, number, number, number] | null;
    changedFactionIds?: number[] | null;
    coreQuotaFactionIds?: number[] | null;
    hasTerritoryLogChange?: boolean;
  }
): void {
  const { params, renderer } = deps;
  // 空差分の受理でも確定版が進むため、受理前の同一バッファと比較する。
  const covered = buf.ctrl && renderer.coversSabUpdate?.(buf.gpuTex, buf.ctrl, msg.writtenSeq);
  const beforeSeq = renderer.lastQueuedSabSeq ?? renderer.lastCommittedSabSeq;
  const rects = msg.gpuDirtyRects ?? msg.dirtyRects;
  if (msg.gpuDirtyRects && !renderer.acceptGpuBatch(buf.gpuTex, buf.ctrl, msg.writtenSeq, !rects?.length)) {
    // 空差分または全量同期済み。生セルの購読者には引き続き通知する。
  } else if (rects && rects.length > 0) {
    for (const r of rects) {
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
  if (msg.hasMinimapChange !== false) {
    const { minX, minY, maxX, maxY } = msg;
    params.notifyMinimapListeners(buf.ctrl && msg.writtenSeq === undefined ? undefined :
      msg.dirtyRects?.length ? msg.dirtyRects : [{ minX, minY, maxX, maxY }]);
  }
  const needsLayerRedraw = () => {
    if (covered) return false;
    if ((renderer.overlayMode !== 2 && renderer.overlayMode !== 7) || renderer.camera.zoom < LAYER_HEATMAP_VALUE_MIN_ZOOM) return false;
    // 旧形式・世代欠落では差分範囲だけで表示の一致を保証できない。
    const seq = beforeSeq;
    if ((msg.numeric === undefined && msg.ownerRects === undefined && msg.layerBounds === undefined) || (buf.sabEnabled && msg.writtenSeq === undefined) ||
        (msg.writtenSeq !== undefined && (seq == null || ((seq + 2) | 0) !== msg.writtenSeq))) return true;
    const mask = renderer.overlayMode === 2 ? 1 : 2;
    if (msg.numeric === undefined && !msg.ownerRects && !msg.layerBounds) return false;
    if (msg.numeric !== undefined && !msg.dirtyRects?.length && !(msg.numeric & mask)) return false;
    const { width, height } = renderer.getCssSize();
    const { cx, cy, zoom } = renderer.camera;
    const dx = Math.max(1, width) / (2 * zoom);
    const dy = Math.max(1, height) / (2 * zoom);
    const intersects = ([x1, y1, x2, y2]: [number, number, number, number]) =>
      x1 <= Math.floor(cx + dx) && x2 >= Math.floor(cx - dx) &&
      y1 <= Math.floor(cy + dy) && y2 >= Math.floor(cy - dy);
    if (msg.numeric !== undefined) {
      if (!msg.dirtyRects?.length) return intersects([msg.minX, msg.minY, msg.maxX, msg.maxY]);
      return msg.dirtyRects.some(r => ((r.numeric ?? 3) & mask) !== 0 &&
        intersects([r.minX, r.minY, r.maxX, r.maxY]));
    }
    if (!msg.ownerRects) return !!msg.layerBounds && intersects(msg.layerBounds);
    return msg.ownerRects.some(intersects) ||
      (renderer.overlayMode === 2 && (msg.layerRects?.some(intersects) ?? true));
  };
  const isCaptureRectDragging =
    params.autoPaintEditActiveRef.current &&
    params.autoPaintRectDragRef?.current?.active &&
    params.autoPaintRectDragRef.current.kind === 'capture';
  const layerDirty = needsLayerRedraw();
  if (layerDirty) {
    if (renderer.overlayMode === 7) renderer.visibleDevRevision++;
    else renderer.visibleLayerRevision++;
  }
  if (
    layerDirty ||
    params.cessionEditActiveRef.current ||
    Boolean(params.cessionPreviewRef.current) ||
    Boolean(params.ceasefirePreviewRef?.current) ||
    Boolean(params.abandonEditActiveRef?.current) ||
    (isCaptureRectDragging && msg.hasFactionChange !== false)
  ) {
    params.labelDirtyRef.current = true;
  }
  // 包囲・補給の更新で既に立ったフラグも拾う。盤面の予約は転送側に任せる。
  if (params.labelDirtyRef.current) renderer.requestOverlayFrame();
  // 旧領有者も通知されるため、第三国による割譲対象の奪取も拾える。
  // 順位制限がある保護国化では第三国の領土・中核変化も順位に影響する。
  const preview = params.ceasefirePreviewRef?.current;
  if (preview && !msg.repackOnly && !msg.recolorOnly) {
    const ids = msg.changedFactionIds;
    const terrain = msg.hasTerrainChange === true;
    const parties = !ids?.length || ids.includes(preview.from_faction_id) || ids.includes(preview.to_faction_id);
    const rank = (params.stateRef.current.diplomacy?.protectorate_suzerain_rank_limit ?? 5) > 0;
    if ((terrain || msg.hasFactionChange !== false || ids?.length) && preview.terms.some(t =>
        (t.kind === 'cession' && (terrain || parties)) ||
        (t.kind === 'protectorate' && (terrain || parties || rank)))) {
      params.scheduleAutoPaintSummaryRefreshRef.current();
    }
  }
  // changedFactionIds は上書き前後の領有者と中核変化を含む。地形変化は海域全体に及ぶ。
  if (!msg.repackOnly && params.notifyGeography) {
    const ids = msg.changedFactionIds;
    if (msg.hasTerrainChange !== false || !Array.isArray(ids) ||
        ids.some(id => !Number.isInteger(id) || id <= 0 || id > 65535) ||
        (!ids.length && msg.hasFactionChange !== false)) {
      params.notifyGeography(null);
    } else if (ids.length) {
      params.notifyGeography(ids);
    }
  }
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
    const supportOff = params.stateRef.current.multiSupport === false;
    if (supportOff && trackedAllyIds && shouldRefreshFactionsForCoreSync(myFid, 0, coreSyncChangedIds, trackedAllyIds)) {
      const dirty = pendingSupportQuotas.get(params.stateRef) ?? new Set<number>();
      for (const id of trackedAllyIds) {
        if (!coreSyncChangedIds || coreSyncChangedIds.includes(id)) dirty.add(id);
      }
      pendingSupportQuotas.set(params.stateRef, dirty);
      params.listFactionsGenRef.current++;
    }
    const isProtectorateTabOpen =
      params.modalRef.current === 'faction' && Boolean(params.protectorateTabOpenRef?.current);
    const isCeasefireModalOpen = Boolean(params.ceasefireModalOpenRef?.current);
    if (
      shouldRefreshFactionsForCoreSync(myFid, remaining, coreSyncChangedIds, supportOff ? undefined : trackedAllyIds) ||
      isProtectorateTabOpen
    ) {
      params.scheduleListFactions();
    } else if (params.modalRef.current === 'ranking' && params.rankingFactionsRef?.current) {
      params.scheduleListFactions(false, params.rankingFactionsRef);
    }
    if (isProtectorateTabOpen || isCeasefireModalOpen) {
      params.scheduleAutoPaintSummaryRefreshRef.current();
    }
  }
  deps.scheduleActiveInspectRefresh();
  // 通常塗りの指定色は選択側にあり、現盤面の色バイトは料金・受益国・順序に影響しない。
  // Worker が全セルを照合した現世代の連続差分だけを除外する。
  const localPaintDiff =
    params.stateRef.current.actionMode === 0 && (msg.recolorOnly === true || msg.colorLayersOnly === true) &&
    !msg.repackOnly && params.boardSyncedRef?.current === true &&
    Number.isSafeInteger(msg.bufferGen) && msg.bufferGen === params.bufferGenRef.current &&
    Number.isSafeInteger(msg.boardVersion) &&
    msg.boardWidth === buf.boardWidth && msg.boardHeight === buf.boardHeight;
  const diffRectsForPlan = msg.dirtyRects?.length ? msg.dirtyRects
    : [{ minX: msg.minX, minY: msg.minY, maxX: msg.maxX, maxY: msg.maxY }];
  const schedule = params.scheduleMultiSelectPlanRef.current as (
    dirtyRects: typeof diffRectsForPlan, local?: { revision: number; recolorOnly: boolean }
  ) => void;
  const revision = buf.ctrl ? msg.writtenSeq : buf.fallbackRev;
  if (localPaintDiff && revision !== undefined && Number.isSafeInteger(revision)) {
    schedule(diffRectsForPlan, { revision, recolorOnly: msg.recolorOnly === true });
  } else {
    schedule(diffRectsForPlan);
  }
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

interface NetWorkerHandlerState {
  lastSettlement?: { season: number; map: number; tick: number };
  batchReconciler: ReturnType<typeof createBatchCellReconciler>;
  activeWsConnSeq: number | null;
  legacySessionWarningShown: boolean;
  lastServerApSyncVersionRef: RefBox<number>;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type NetWorkerMsg = any;
type CurBuf = NonNullable<NetWorkerHandlerDeps['params']['buffersRef']['current']>;

function isConnectionBalance(type: unknown): boolean {
  return type === 'batch_discount_debt_updated' || type === 'ap_synced' || type === 'ap_granted';
}

function handleWsStatusMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg
): void {
  const { params } = deps;
if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) return;
if (typeof msg.wsConnSeq === 'number') {
  if (state.activeWsConnSeq !== null && msg.wsConnSeq < state.activeWsConnSeq) return;
  state.activeWsConnSeq = msg.wsConnSeq;
}
inspectContexts.delete(deps.logicWorker);
params.setWsConnected(msg.connected);
if (msg.connected) {
  state.lastServerApSyncVersionRef.current = 0;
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
    conferenceChanged(params.stateRef.current.user);
    // サーバー再起動でプロセス内 map_generation がリセットされても受理できるよう
    // 旧接続の残高・タイマー・保留通知・取得中 /me を失効させて現行残高を再取得する。
    // ユーザー初期化前の実切断でも当該接続で確実に再取得する。
    if (params.pendingUserEventsRef?.current.length) {
      params.pendingUserEventsRef.current = params.pendingUserEventsRef.current.filter(
        (item) => !isConnectionBalance(item.event?.type)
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
        (item) => !isConnectionBalance(item.event?.type)
      );
    }
    params.resetBatchDiscountDebtRef?.current();
  }
  params.sentActionQueueRef.current = [];
}
return;
}

function handleSnapshotReadyMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg,
  curBuf: CurBuf | null
): void {
  const { params, renderer, logicWorker } = deps;
if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) return;
if (params.timelapseModeRef.current || !curBuf) return;
if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) return;
const msgW = msg.boardWidth;
const msgH = msg.boardHeight;
// Worker 側で非 SAB フォールバックが起きた場合も rawBytes/gpuBytes を優先処理して描画する
if (msg.rawBytes && msg.gpuBytes) {
  if (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight) return;
  const rawArr = new Uint8Array(msg.rawBytes);
  const gpuArr = new Uint8Array(msg.gpuBytes);
  if (
    rawArr.byteLength !== curBuf.rawCells.byteLength ||
    gpuArr.byteLength !== curBuf.gpuTex.byteLength
  ) {
    return;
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
  curBuf.geographyRev = (curBuf.geographyRev ?? 0) + 1;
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
    renderer.uploadDevFull(curBuf.devCells, msgW, msgH, params.bufferGenRef.current);
  }
} else if (curBuf.sabEnabled) {
  curBuf.terrainRev = (curBuf.terrainRev ?? 0) + 1;
  renderer.uploadFullBoard(curBuf.gpuTex, msgW, curBuf.ctrl, msgH);
  if (curBuf.devCells && curBuf.devCells.byteLength === msgW * msgH) {
    renderer.uploadDevFull(curBuf.devCells, msgW, msgH, params.bufferGenRef.current);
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
  return;
}
inspectContexts.delete(logicWorker);
// 新しい盤面の計算結果が届くまで旧盤面の座標で描かない。
if (params.factionLabelsRef) params.factionLabelsRef.current = [];
params.noteFactionBoard?.(msg.boardGeneration ?? null);
if (curBuf.devCells) {
  logicWorker.postMessage({ type: 'devReady', generation: params.developmentGenRef ? ++params.developmentGenRef.current : 0, ready: false });
  beginMapDevelopment(curBuf.devCells, {
    snapshotGen: msg.snapshotGen, bufferGen: params.bufferGenRef.current,
    wsGen: params.wsGenRef.current, wsConnSeq: msg.wsConnSeq,
  });
}
const isAuthoritativeSnapshot = msg.authoritative !== false;
const reconcileDeferred = msg.reconcileDeferred === true;
const snapBufferGen = msg.bufferGen ?? params.bufferGenRef.current;
if (isAuthoritativeSnapshot) {
  state.batchReconciler.noteSnapshot(
    msg.snapshotGen,
    msg.boardVersion,
    msg.wsConnSeq,
    snapBufferGen,
    !reconcileDeferred
  );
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
  if (!reconcileDeferred) {
    state.batchReconciler.reconcile(curBuf, true);
  }
} else {
  deps.noteEncirclementSnapshotVersion?.(
    msg.boardVersion,
    msg.wsConnSeq,
    false,
    snapBufferGen
  );
}
params.notifyMinimapListeners();
params.setBoardLoaded(true);
params.notifyGeography?.(null);
params.labelDirtyRef.current = true;
renderer.requestRender();
params.refreshActiveInspectRef.current();
params.scheduleMultiSelectPlanRef.current();
if (
  params.autoPaintEditActiveRef.current ||
  params.modalRef.current === 'autopaint' ||
  params.cessionEditActiveRef.current ||
  (params.modalRef.current === 'faction' && Boolean(params.protectorateTabOpenRef?.current)) ||
  Boolean(params.ceasefireModalOpenRef?.current)
) {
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
return;
}

function showChanges(deps: NetWorkerHandlerDeps, msg: NetWorkerMsg) {
  if (!level || !msg.changes?.length) return;
  const { renderer, params } = deps;
  const { width, height } = renderer.getCssSize();
  boardChanges(
    params.fxListRef.current,
    msg.changes,
    msg.transfers ?? 0,
    renderer.camera,
    width,
    height,
    performance.now(),
    params.buffersRef.current ?? undefined,
    params.stateRef.current.diplomacy
  );
  renderer.requestRender();
}

// 同じ所有者の中核化は差分だけで復旧が確定する。削除前に演出対象を残す。
function pruneSupplyCut(
  map: EncirclementTicksMap, idx: number, bytes: Uint8Array, off: number,
  restored: EncirclementTicksMap
): boolean {
  const entry = map.get(idx);
  if (!entry) return false;
  const sameOwner = (bytes[off] & 1) &&
    (bytes[off + 4] | (bytes[off + 5] << 8)) === entry.ownerFactionId;
  if (sameOwner) {
    if (!(bytes[off + 3] & 1)) return false;
    if (restored.size < 32) restored.set(idx, entry);
  }
  return map.delete(idx);
}

function handleDirtyRectMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg,
  curBuf: CurBuf | null
): void {
  const { params } = deps;
if (params.timelapseModeRef.current || !curBuf) return;
if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) return;
const msgW = msg.boardWidth;
const msgH = msg.boardHeight;
if (msgW && (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight)) return;
showChanges(deps, msg);
const preserveEncirclementTicks =
  !msg.repackOnly && (msg.geographyChanged === false || Boolean(deps.shouldSkipEncirclementPruning?.(msg.boardVersion)));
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
let refreshSupply = false;
if (
  !msg.repackOnly &&
  !preserveEncirclementTicks &&
  params.supplyCutTicksMapRef &&
  params.supplyCutTicksMapRef.current.size > 0
) {
  const scMap = params.supplyCutTicksMapRef.current;
  const restored: EncirclementTicksMap = new Map();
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
      if (pruneSupplyCut(scMap, idx, dirtyBytes, recOff + 4, restored)) {
        supplyCutChanged = true;
      }
    }
    if (restored.size) {
      deps.noteCoreLabel?.(msg.boardVersion);
      restoreSupply(params.fxListRef.current, restored, scMap, curBuf, performance.now());
      deps.renderer.requestRender();
    }
    refreshSupply = restored.size > 0;
  } else if (curBuf.sabEnabled) {
    // 大量差分で個別セルが省略された場合も復旧判定用の比較元を保持する。
    refreshSupply = true;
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
  refreshSupply || syncRes.needsEncirclementRefresh ||
  (!msg.repackOnly && !preserveEncirclementTicks && activeOnlySiegeMode && msg.recolorOnly !== true)
) {
  deps.scheduleJitteredEncirclementTicksRefresh(false, refreshSupply || activeOnlySiegeMode);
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
state.batchReconciler.noteDiff(msg.boardVersion);
state.batchReconciler.reconcile(curBuf);
finalizeDirtyRectUpdate(deps, curBuf, msg);
return;
}

function handleDirtyRectFallbackMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg,
  curBuf: CurBuf | null
): void {
  const { params, logicWorker } = deps;
if (params.timelapseModeRef.current || !curBuf) return;
if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) return;
const msgW = msg.boardWidth;
const msgH = msg.boardHeight;
if (msgW !== curBuf.boardWidth || msgH !== curBuf.boardHeight) return;
const patchBuf = msg.patchBytes as ArrayBuffer | undefined;
const count = Number(msg.count ?? 0);
if (!patchBuf || count <= 0 || patchBuf.byteLength < count * FALLBACK_PATCH_STRIDE) {
  return;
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
const preserveEncirclementTicks = msg.geographyChanged === false || Boolean(
  deps.shouldSkipEncirclementPruning?.(msg.boardVersion)
);
const view = new DataView(patchBuf);
const bytes = new Uint8Array(patchBuf);
const supply = !preserveEncirclementTicks ? params.supplyCutTicksMapRef?.current : undefined;
const restored: EncirclementTicksMap | undefined = supply?.size ? new Map() : undefined;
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
  {
    const oldOff = cellIdx * CELL_BYTES;
    const oldLand = curBuf.rawCells[oldOff] & 1;
    const oldCore = curBuf.rawCells[oldOff + 3] & 1;
    const oldFid = curBuf.rawCells[oldOff + 4] | (curBuf.rawCells[oldOff + 5] << 8);
    const newLand = bytes[off + 4] & 1;
    const newCore = bytes[off + 4 + 3] & 1;
    const newFid = bytes[off + 4 + 4] | (bytes[off + 4 + 5] << 8);
    if (oldLand !== newLand || oldFid !== newFid || oldCore !== newCore) {
      if (oldLand !== newLand) curBuf.geographyTerrainRev = (curBuf.geographyTerrainRev ?? 0) + 1;
      curBuf.geographyRev = (curBuf.geographyRev ?? curBuf.fallbackRev ?? 0) + 1;
    }
    if (oldLand !== newLand || oldFid !== newFid || (!oldCore && newCore)) {
      computedInvalidatedCells?.push(cellIdx);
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
    const prunedSupplyCut = supply && restored &&
      pruneSupplyCut(supply, cellIdx, bytes, off + 4, restored);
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
if (restored?.size && supply) {
  deps.noteCoreLabel?.(msg.boardVersion);
  restoreSupply(params.fxListRef.current, restored, supply, curBuf, performance.now());
  deps.renderer.requestRender();
}
if (restored?.size || (!preserveEncirclementTicks && activeOnlySiegeMode && count > 0 && msg.recolorOnly !== true)) {
  deps.scheduleJitteredEncirclementTicksRefresh(false, true);
}
showChanges(deps, msg);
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
state.batchReconciler.noteDiff(msg.boardVersion);
state.batchReconciler.reconcile(curBuf);
if (needsRepack) msg.gpuDirtyRects = undefined;
finalizeDirtyRectUpdate(deps, curBuf, msg);
return;
}

function handleActionResultMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg,
  curBuf: CurBuf | null
): void {
  const { params, renderer } = deps;
const dequeued = dequeueActionResult(
  params.sentActionQueueRef.current,
  msg.wsGen,
  params.wsGenRef.current,
  msg.wsConnSeq,
  params.boardSyncConnSeqRef?.current
);
if (dequeued.ignored) return;
params.sentActionQueueRef.current = dequeued.nextQueue;
const sent = dequeued.sent;
const pendingCell = sent?.wasBatch
  ? params.unknownBatchCellsRef?.current.get(`${sent.x},${sent.y}`)
  : undefined;
if (pendingCell && (pendingCell.actionId !== sent?.id || pendingCell.wsGen !== msg.wsGen)) {
  return;
}
const targetFid = sent?.warTargetFactionId;
if (msg.status === STATUS_OK && targetFid && msg.targetFaction !== targetFid) {
  const cur = params.stateRef.current;
  const myFid = sent.warActorFactionId ?? 0;
  const current = myFid > 0 && myFid === cur.user?.faction_id &&
    sent.warDiplomacy === cur.diplomacy && sent.warScopeVersion !== undefined;
  const diplomacy = current ? addWarToDiplomacy(cur.diplomacy, myFid, targetFid) : cur.diplomacy;
  if (!current && !isAtWarInDiplomacy(cur.diplomacy, myFid, targetFid)) {
    params.scheduleDiplomacyRefreshNow();
  }
  // war_declared が先着した場合は進行中の外交同期を維持する
  if (diplomacy !== cur.diplomacy) {
    params.diplomacyGenRef.current += 1;
    params.stateRef.current = { ...cur, diplomacy };
    params.setDiplomacy((prev) => prev === cur.diplomacy ? diplomacy : prev);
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
    if (msgApVersion <= state.lastServerApSyncVersionRef.current) {
      // 別タブのより新しい確定版が先に反映済みのため、古い応答値で上書きしない
      if (sent?.crossedTick) {
        params.scheduleUserRefresh();
      }
      return;
    }
    state.lastServerApSyncVersionRef.current = msgApVersion;
    if (needsApRefresh) {
      params.scheduleUserRefresh();
    } else {
      params.syncUserAp(ap);
    }
    return;
  }
  // 旧サーバー応答で版が欠落し、既に他タブ通知を受信済みなら順序不明のため /me で再照合する
  if (needsApRefresh || state.lastServerApSyncVersionRef.current > 0) {
    params.scheduleUserRefresh();
  } else {
    params.syncUserAp(ap);
  }
};
const isStaleApResult =
  (msgApVersion !== null && msgApVersion <= state.lastServerApSyncVersionRef.current) ||
  (msgApVersion === null && state.lastServerApSyncVersionRef.current > 0);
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
  state.batchReconciler.reconcileDelayedActionResult({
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
  return;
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
    return;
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
    return;
  }
  playNoticeSound();
  const cur = params.stateRef.current;
  const hi = params.hoverInfoRef.current;
  params.scheduleDiplomacyRefreshNow?.();
  const serverCost =
    typeof msg.costAp === 'number' && msg.costAp > 0 ? msg.costAp : undefined;
  params.setPendingWar({
    x: sent?.x ?? hi?.x ?? 0,
    y: sent?.y ?? hi?.y ?? 0,
    mode: sent?.mode ?? cur.actionMode,
    colorId: sent?.colorId ?? cur.selectedColorId,
    ...(sent?.expectedOwner ? { expectedOwner: sent.expectedOwner } : {}),
    targetFactionId: msg.targetFaction,
    actorFactionId: cur.user?.faction_id ?? undefined,
    costAp: serverCost ?? (sent?.costKnown ? sent.costAp : hi?.costAp) ?? 1,
    ...(curLiveViewGen !== undefined ? { liveViewGen: curLiveViewGen } : {}),
  });
} else if (msg.status === STATUS_ERROR) {
  if (
    sent &&
    !sent.wasBatch &&
    !params.timelapseModeRef.current &&
    (sent.liveViewGen === undefined || sent.liveViewGen === params.liveViewGenRef?.current)
  ) {
    emit(params.fxListRef.current, {
      x: sent.x,
      y: sent.y,
      kind: 'error',
      local: true,
      startedAt: performance.now(),
      duration: 320,
      text: '',
      color: '#ff4558',
    });
    renderer.requestRender();
  }
  syncApFromActionResult(msg.ap);
  if (batchWaiter) {
    batchWaiter({
      kind: 'error',
      ap: effectiveBatchAp,
      costAp: msg.costAp,
      message: msg.message ?? '操作に失敗しました',
    });
    return;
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
      // 受益国色は確定時の値を優先。旧サーバーの空メッセージだけ外交一覧で補う。
      const match = /^support:([0-9]{1,3})$/.exec(msg.message ?? '');
      const confirmedColor = match && Number(match[1]) <= 255 ? Number(match[1]) : undefined;
      const diplomacy = params.stateRef.current.diplomacy;
      const ally = msg.appliedOwner && prevUser?.faction_id && msg.appliedOwner !== prevUser.faction_id &&
        (confirmedColor !== undefined || (!msg.message && diplomacy &&
          resolveSupport(diplomacy, prevUser.faction_id)?.allies[0]?.includes(msg.appliedOwner)));
      emit(params.fxListRef.current, {
        local: true,
        ...(ally
          ? {
              kind: 'support' as const,
              accent: tint(
                confirmedColor ?? params.stateRef.current.factions.find((f) => f.id === msg.appliedOwner)?.color_id
              ),
            }
          : {}),
        x: sent.x,
        y: sent.y,
        text:
          (sent.mode === 0 || sent.mode === 2) && displayCost > 0
            ? `-${formatAp(displayCost)} AP`
            : '',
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
return;
}

function handleTickSyncMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg
): void {
  const { params } = deps;
if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) return;
const curWsGen = msg.wsGen ?? params.wsGenRef.current;
const subKey = `${curWsGen}:${typeof msg.wsConnSeq === 'number' ? msg.wsConnSeq : 0}`;
const beforeTick = params.stateRef.current.season;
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
  map_generation: prev.season_id === msg.seasonId ? prev.map_generation : undefined,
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
  if (!isInitialTickSync || state.lastServerApSyncVersionRef.current <= 0) {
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
  // 通常の1Tick進行は直後のhourly_tickで全体同期の要否が確定する。
  const regularTick = !isInitialTickSync && !seasonChanged && beforeTick?.phase === 'active' &&
    msg.phase === 'active' && beforeTick.season_id === msg.seasonId &&
    beforeTick.tick_number + 1 === msg.tickNumber;
  params.scheduleJitteredMetadataRefresh(regularTick);
}
if (params.modalRef.current === 'logs') {
  params.setLogsLiveSignal((n) => n + 1);
}
return;
}

function handleServerEventMessage(
  deps: NetWorkerHandlerDeps,
  state: NetWorkerHandlerState,
  msg: NetWorkerMsg,
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  processServerEvent: (e: any, wsGen?: number) => void
): void {
  const { params } = deps;
if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) return;
const e = msg.event;
if (isConnectionBalance(e?.type) && typeof msg.wsConnSeq === 'number' &&
    state.activeWsConnSeq !== null && msg.wsConnSeq !== state.activeWsConnSeq) return;
const privateNotice = PRIVATE_DIPLOMACY_NOTICES.has(e?.type);
if ((privateNotice || e?.type === 'alliance_request_notice') && state.activeWsConnSeq !== null &&
    msg.wsConnSeq !== state.activeWsConnSeq) return;
// 本文のある個人宛て通知は受信セッションに限定し、本人を確認できない場合は履歴から復元する。
const recipient = privateNotice ? params.wsSessionIdentityRef?.current : null;
if (privateNotice && (!recipient?.userId || !recipient.logoutId ||
    recipient.wsGen !== params.wsGenRef.current ||
    (recipient.wsConnSeq !== null && recipient.wsConnSeq !== msg.wsConnSeq) ||
    (params.userInitializedRef.current && !matchesScreenIdentity(recipient, true, params.stateRef.current.user)))) {
  if (params.stateRef.current.user?.logout_id) params.scheduleNotifReconnectFetch();
  return;
}
if (e && e.type === 'ws_session_ready') {
  if (typeof msg.wsConnSeq === 'number') {
    if (state.activeWsConnSeq !== null && msg.wsConnSeq < state.activeWsConnSeq) return;
    if (state.activeWsConnSeq !== null && msg.wsConnSeq > state.activeWsConnSeq) {
      state.lastServerApSyncVersionRef.current = 0;
    }
    state.activeWsConnSeq = msg.wsConnSeq;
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
        ...(e.bulk_reinforce === true ? { bulkReinforce: true } : {}),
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
    if (!state.legacySessionWarningShown) {
      state.legacySessionWarningShown = true;
      params.addToast(
        isLegacyWithoutIdentity
          ? 'サーバーとの互換性を確認できないため操作できません。ページを再読み込みしてください'
          : 'セッションの本人確認に失敗しました。ページを再読み込みしてください',
        'error'
      );
    }
  } else {
    state.legacySessionWarningShown = false;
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
  return;
}
if (e && e.type === 'session_revoked') {
  if (typeof msg.wsConnSeq === 'number' && state.activeWsConnSeq !== null && msg.wsConnSeq < state.activeWsConnSeq) {
    return;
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
  if (tickApVer !== null && tickApVer > state.lastServerApSyncVersionRef.current) {
    state.lastServerApSyncVersionRef.current = tickApVer;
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
      ...(isConnectionBalance(e.type) ? { wsConnSeq: msg.wsConnSeq } : {}),
      ...(recipient ? { recipient } : {}),
      queuedAtMs: Date.now(),
      ...(params.notifSeqRef ? { queuedSeq: ++params.notifSeqRef.current } : {}),
    });
  }
  return;
}
if (e?.type === 'season_reset' || e?.type === 'map_regenerated') {
  params.fxListRef.current = [];
  state.lastSettlement = undefined;
} else if (!params.timelapseModeRef.current && e) {
  const cur = params.stateRef.current;
  const now = performance.now();
  if (e.type === 'war_declared' || e.type === 'faction_extinct') {
    const war = e.type === 'war_declared';
    const id = war ? e.attacker_faction_id : e.faction_id;
    const anchor = params.factionLabelsRef?.current.find((a) => a.factionId === id && a.isPrimary);
    const last = !war
      ? params.fxListRef.current.find((f) => f.previous === id && now - f.startedAt < 800)
      : undefined;
    emit(params.fxListRef.current, {
      x: last?.x ?? anchor?.centerX ?? -100000,
      y: last?.y ?? anchor?.centerY ?? -100000,
      kind: war ? 'war' : 'extinct',
      banner: true,
      startedAt: now,
      duration: 2300,
      color: tint(cur.factions.find((f) => f.id === id)?.color_id),
      accent: war
        ? tint(cur.factions.find((f) => f.id === e.defender_faction_id)?.color_id)
        : undefined,
      text: war
        ? (e.attacker_name ?? '') + ' ⚔ 宣戦布告 ' + (e.defender_name ?? '')
        : (e.faction_name ?? '勢力') + ' 滅亡',
    });
    deps.renderer.requestRender();
  }
  if (e.type === 'hourly_tick' && e.settled === true) {
    const mine = cur.factions.find((f) => f.id === cur.user?.faction_id);
    const { season_id: season, map_generation: map, tick_number: tick } = e;
    const last = state.lastSettlement;
    if (mine && season === cur.season.season_id && map === cur.season.map_generation &&
        Number.isSafeInteger(map) && Number.isSafeInteger(tick) &&
        !(last && last.season === season && last.map === map && last.tick >= tick)) {
      state.lastSettlement = { season, map, tick };
      const delta = e.settlement_deltas?.[mine.id];
      const amount = Number.isSafeInteger(delta) ? delta : undefined;
      emit(params.fxListRef.current, {
        kind: 'settlement', banner: true, x: 0, y: 0, color: tint(mine.color_id),
        startedAt: now, duration: 2000, amount,
        text: amount === undefined ? '決算完了' : cur.season.point_unit ?? '💰',
      });
      deps.renderer.requestRender();
      params.scheduleListFactions(true);
    }
  }
}
processServerEvent(e, msg.wsGen);
return;
}

/** Network Worker のメッセージ受信ハンドラを生成する */
export function createNetWorkerMessageHandler(
  deps: NetWorkerHandlerDeps,
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  processServerEvent: (e: any, wsGen?: number) => void
): (ev: MessageEvent) => void {
  const { params, renderer, logicWorker } = deps;
  const state: NetWorkerHandlerState = {
    batchReconciler: createBatchCellReconciler(pickBatchCellReconcilerDeps(params)),
    activeWsConnSeq: null,
    legacySessionWarningShown: false,
    lastServerApSyncVersionRef: (deps.lastServerApSyncVersionRef ??= { current: 0 }),
  };
  return (ev: MessageEvent) => {
    const msg = ev.data;
    const curBuf = params.buffersRef.current;
    if (msg.type === 'devDiff' || msg.type === 'devSnapshotReady' ||
        msg.type === 'devSnapshotReconcileReady' || msg.type === 'devSnapshotOverflow' ||
        msg.type === 'devSnapshotUnsynced') {
      if ((msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) ||
          (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) ||
          (state.activeWsConnSeq !== null && msg.wsConnSeq !== undefined &&
            msg.wsConnSeq !== state.activeWsConnSeq)) return;
    }

    switch (msg.type) {
      case 'wsStatus':
        handleWsStatusMessage(deps, state, msg);
        break;
      case 'boardSyncStatus': {
        if (msg.wsGen !== undefined && msg.wsGen !== params.wsGenRef.current) break;
        if (typeof msg.wsConnSeq === 'number') {
          if (state.activeWsConnSeq !== null && msg.wsConnSeq < state.activeWsConnSeq) break;
          state.activeWsConnSeq = msg.wsConnSeq;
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
          if (params.stateRef.current.actionMode === 2) params.scheduleMultiSelectPlanRef.current();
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
      case 'devSnapshotUnsynced':
      case 'devSnapshotOverflow':
        if (curBuf?.devCells) noteMapDevelopment(curBuf.devCells, msg, false);
        if (!params.timelapseModeRef.current && renderer.overlayMode === 7) renderer.requestRender();
        state.batchReconciler.invalidateDev();
        logicWorker.postMessage({ type: 'devReady', generation: params.developmentGenRef ? ++params.developmentGenRef.current : 0, ready: false });
        deps.scheduleActiveInspectRefresh();
        if (params.stateRef.current.actionMode === 2) params.scheduleMultiSelectPlanRef.current();
        break;
      case 'devSnapshotReady': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        if (
          msg.wsConnSeq !== undefined &&
          params.boardSyncConnSeqRef?.current !== null &&
          params.boardSyncConnSeqRef?.current !== undefined &&
          msg.wsConnSeq !== params.boardSyncConnSeqRef.current
        ) {
          break;
        }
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
          renderer.uploadDevFull(
            curBuf.devCells,
            msgW,
            msgH,
            msg.bufferGen ?? params.bufferGenRef.current
          );
        }
        const isAuthoritativeDev = msg.authoritative !== false;
        const devReconcileDeferred = msg.reconcileDeferred === true;
        if (curBuf.devCells) {
          noteMapDevelopment(curBuf.devCells, msg, isAuthoritativeDev && !devReconcileDeferred);
        }
        logicWorker.postMessage({ type: 'devReady', generation: params.developmentGenRef ? ++params.developmentGenRef.current : 0, ready: isAuthoritativeDev && !devReconcileDeferred });
        let devAccepted = false;
        if (isAuthoritativeDev && !devReconcileDeferred) {
          devAccepted = state.batchReconciler.noteDevSnapshot(
            msg.bufferGen ?? params.bufferGenRef.current,
            msg.wsConnSeq, msg.snapshotVersion
          );
          if (devAccepted) {
            state.batchReconciler.reconcile(curBuf, true);
          }
        }
        params.requestOverlayRedrawRef.current();
        deps.scheduleActiveInspectRefresh();
        if (params.stateRef.current.actionMode === 2 || devAccepted) {
          params.scheduleMultiSelectPlanRef.current();
        }
        break;
      }
      case 'devSnapshotReconcileReady': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        if (
          msg.wsConnSeq !== undefined &&
          params.boardSyncConnSeqRef?.current !== null &&
          params.boardSyncConnSeqRef?.current !== undefined &&
          msg.wsConnSeq !== params.boardSyncConnSeqRef.current
        ) {
          break;
        }
        if (curBuf.devCells) noteMapDevelopment(curBuf.devCells, msg, true);
        if (renderer.overlayMode === 7) renderer.requestRender();
        const devAccepted = state.batchReconciler.noteDevSnapshot(
          msg.bufferGen ?? params.bufferGenRef.current,
          msg.wsConnSeq, msg.snapshotVersion
        );
        if (devAccepted) {
          logicWorker.postMessage({ type: 'devReady', generation: params.developmentGenRef ? ++params.developmentGenRef.current : 0, ready: true });
          deps.scheduleActiveInspectRefresh();
          state.batchReconciler.reconcile(curBuf, true);
          params.scheduleMultiSelectPlanRef.current();
        }
        break;
      }
      case 'snapshotReconcileReady': {
        if (params.timelapseModeRef.current || !curBuf) break;
        if (msg.bufferGen !== undefined && msg.bufferGen !== params.bufferGenRef.current) break;
        if (
          msg.wsConnSeq !== undefined &&
          params.boardSyncConnSeqRef?.current !== null &&
          params.boardSyncConnSeqRef?.current !== undefined &&
          msg.wsConnSeq !== params.boardSyncConnSeqRef.current
        ) {
          break;
        }
        const accepted = state.batchReconciler.noteBoardReconcileReady(
          msg.bufferGen ?? params.bufferGenRef.current,
          msg.wsConnSeq,
          msg.boardVersion
        );
        if (accepted) {
          state.batchReconciler.reconcile(curBuf, true);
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
        showChanges(deps, msg);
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
        const devDirtyRects =
          msg.dirtyRects && msg.dirtyRects.length > 0
            ? msg.dirtyRects
            : [{ minX: msg.minX, minY: msg.minY, maxX: msg.maxX, maxY: msg.maxY }];
        if (curBuf.devCells) {
          if (msg.devSequence !== undefined) noteDevelopmentSequence(curBuf.devCells, msg.devSequence);
          const gen = msg.bufferGen ?? params.bufferGenRef.current;
          if (msg.dirtyRects && msg.dirtyRects.length > 1) {
            renderer.uploadDevSubRects(curBuf.devCells, bw, bh, msg.dirtyRects, gen);
          } else {
            renderer.uploadDevSubRect(
              curBuf.devCells,
              bw,
              bh,
              msg.minX,
              msg.minY,
              msg.maxX,
              msg.maxY,
              gen
            );
          }
        }
        params.requestOverlayRedrawRef.current();
        deps.scheduleActiveInspectRefresh();
        state.batchReconciler.noteDevDiff(msg.devVersion);
        state.batchReconciler.reconcile(curBuf, false);
        if (params.stateRef.current.actionMode === 2) {
          (
            params.scheduleMultiSelectPlanRef.current as (
              dirtyRects?: ReadonlyArray<{ minX: number; minY: number; maxX: number; maxY: number }> | null
            ) => void
          )(devDirtyRects);
        }
        break;
      }
      case 'snapshotReady':
        handleSnapshotReadyMessage(deps, state, msg, curBuf);
        break;
      case 'dirtyRect':
        handleDirtyRectMessage(deps, state, msg, curBuf);
        break;
      case 'dirtyRectFallback':
        handleDirtyRectFallbackMessage(deps, state, msg, curBuf);
        break;
      case 'actionResult':
        handleActionResultMessage(deps, state, msg, curBuf);
        break;
      case 'tickSync':
        handleTickSyncMessage(deps, state, msg);
        break;
      case 'serverEvent':
        handleServerEventMessage(deps, state, msg, processServerEvent);
        break;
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

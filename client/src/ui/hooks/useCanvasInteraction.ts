import { computePinchState, movePinch, type PinchState } from '../../shared/boardViewport';
import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import {
  getDragStartThresholdPx,
  shouldStartPanInertia,
  stepPanInertia,
  updatePanVelocity,
} from '../../shared/panInertia';
import {
  ActionMode,
  DiplomacyState,
  FactionSummary,
  HoverInfo,
  SeasonStatus,
  UserProfile,
} from '../../shared/protocol';
import { computeWheelZoomFactor } from '../../shared/wheelZoom';
import {
  AutoPaintPointerDeps,
  cancelAutoPaintPointer,
  handleAutoPaintClick,
  handleAutoPaintPointerDown,
  handleAutoPaintPointerMove,
  handleAutoPaintPointerUp,
  interruptAutoPaintForPinch,
  syncAutoPaintHoverHandle,
} from './canvasInteraction/autoPaintPointer';
import {
  cancelAbandonPointer,
  AbandonPointerDeps,
  handleAbandonPointerDown,
  handleAbandonPointerMove,
  handleAbandonPointerUp,
  interruptAbandonForPinch,
} from './canvasInteraction/abandonPointer';
import {
  cancelCessionPointer,
  CessionPointerDeps,
  handleCessionClick,
  handleCessionPointerDown,
  handleCessionPointerMove,
  handleCessionPointerUp,
  interruptCessionForPinch,
} from './canvasInteraction/cessionPointer';
import {
  cancelMultiSelectPointer,
  handleMultiSelectClusterClick,
  handleMultiSelectPointerDown,
  handleMultiSelectPointerMove,
  handleMultiSelectPointerUp,
  interruptMultiSelectForPinch,
  isMultiSelectPanClick,
  MultiSelectPointerDeps,
  shouldSuppressMultiSelectClick,
} from './canvasInteraction/multiSelectPointer';
import {
  executeSingleCellAction,
  ExecuteSingleCellActionDeps,
  handleNormalBoardClick,
  NormalBoardClickDeps,
} from './canvasInteraction/singleCellAction';
import { useCanvasInspect, UseCanvasInspectParams } from './canvasInteraction/useCanvasInspect';
import { GlContextStatus, isGlContextBlocked } from './glContextGuard';
import { RefBox } from './useNotificationController';

export type UseCanvasInteractionParams = Omit<UseCanvasInspectParams, 'stateRef'> &
  Omit<AutoPaintPointerDeps, 'stateRef'> &
  Omit<CessionPointerDeps, 'stateRef'> &
  Omit<AbandonPointerDeps, 'stateRef'> &
  Omit<MultiSelectPointerDeps, 'stateRef'> &
  Omit<ExecuteSingleCellActionDeps, 'stateRef'> &
  Omit<NormalBoardClickDeps, 'stateRef'> & {
    glContextStatus?: GlContextStatus;
    glContextLossSeqRef?: RefBox<number>;
    liveViewGenRef?: RefBox<number>;
    modalOpen?: boolean;
    modalRef?: RefBox<unknown | null>;
    stateRef: RefBox<{
      boardWidth: number;
      boardHeight: number;
      boardLoaded: boolean;
      user: UserProfile | null;
      factions: FactionSummary[];
      diplomacy: DiplomacyState;
      season: SeasonStatus;
      actionMode: ActionMode;
      selectedColorId: number;
      paintColorId: number | null;
      eyedropperActive: boolean;
      selectedCell: { x: number; y: number } | null;
      confirmTapMode: boolean;
    }>;
  };

export type PointerClickIntent =
  | 'none'
  | 'pan'
  | 'autoPaint-capture-cluster'
  | 'cession-cluster'
  | 'multiSelect-eyedropper'
  | 'multiSelect-cluster'
  | 'normal-eyedropper'
  | 'faction-spawn-pick'
  | 'normal-paint-confirm'
  | 'normal-paint-immediate'
  | 'normal-recolor-confirm'
  | 'normal-recolor-immediate'
  | 'normal-develop-confirm'
  | 'normal-develop-immediate';

export type PointerClickIntentDeps = Pick<
  UseCanvasInteractionParams,
  | 'stateRef'
  | 'timelapseModeRef'
  | 'autoPaintEditActiveRef'
  | 'autoPaintSavingRef'
  | 'autoPaintEditToolRef'
  | 'autoPaintCaptureSelectModeRef'
  | 'autoPaintSpacePanRef'
  | 'cessionEditActiveRef'
  | 'cessionEditToolRef'
  | 'cessionSpacePanRef'
  | 'cessionPreviewRef'
  | 'ceasefirePreviewRef'
  | 'multiSelectActiveRef'
  | 'multiSelectRunningRef'
  | 'multiSelectToolRef'
  | 'multiSelectSpacePanRef'
  | 'abandonEditActiveRef'
  | 'factionSpawnPickActiveRef'
>;

/** 押下・解放時点のモードとツールからクリック操作の目的を解決する */
export function resolvePointerClickIntent(
  params: PointerClickIntentDeps,
  isMiddleMouse: boolean
): PointerClickIntent {
  if (isMiddleMouse || params.timelapseModeRef.current) return 'none';

  if (params.autoPaintEditActiveRef.current) {
    if (params.autoPaintSavingRef.current) return 'none';
    if (params.autoPaintSpacePanRef.current || params.autoPaintEditToolRef.current === 'pan') {
      return 'pan';
    }
    if (
      params.autoPaintEditToolRef.current === 'capture' &&
      params.autoPaintCaptureSelectModeRef.current === 'cluster'
    ) {
      return 'autoPaint-capture-cluster';
    }
    return 'none';
  }

  if (params.cessionEditActiveRef.current) {
    if (params.cessionSpacePanRef.current || params.cessionEditToolRef.current === 'pan') {
      return 'pan';
    }
    if (params.cessionEditToolRef.current === 'cluster') {
      return 'cession-cluster';
    }
    return 'none';
  }

  if (
    params.cessionPreviewRef.current !== null ||
    params.ceasefirePreviewRef?.current ||
    params.abandonEditActiveRef?.current
  ) {
    return 'none';
  }

  const cur = params.stateRef.current;
  const isEyedropperNow =
    cur.eyedropperActive &&
    (cur.actionMode === 1 || (cur.actionMode === 0 && Boolean(cur.user?.permissions.can_recolor)));

  if (params.multiSelectActiveRef.current) {
    if (params.multiSelectRunningRef.current) return 'none';
    if (params.multiSelectSpacePanRef.current || params.multiSelectToolRef.current === 'pan') {
      return 'pan';
    }
    if (isEyedropperNow) return 'multiSelect-eyedropper';
    if (params.multiSelectToolRef.current === 'cluster') return 'multiSelect-cluster';
    return 'none';
  }

  if (isEyedropperNow) return 'normal-eyedropper';
  if (params.factionSpawnPickActiveRef.current) return 'faction-spawn-pick';
  if (cur.actionMode === 0) {
    return cur.confirmTapMode ? 'normal-paint-confirm' : 'normal-paint-immediate';
  }
  if (cur.actionMode === 2) {
    return cur.confirmTapMode ? 'normal-develop-confirm' : 'normal-develop-immediate';
  }
  return cur.confirmTapMode ? 'normal-recolor-confirm' : 'normal-recolor-immediate';
}

/** 押下時と解放時のクリック目的が一致し、かつ実行可能な目的であるか判定する */
export function shouldExecutePointerClick(
  pressIntent: PointerClickIntent,
  releaseIntent: PointerClickIntent
): boolean {
  if (pressIntent === 'none' || pressIntent === 'pan') return false;
  return pressIntent === releaseIntent;
}

/** 押下時と解放時の盤面セルが一致しているか判定する */
export function isSamePointerClickCell(
  pressCell: { x: number; y: number } | null,
  releaseCell: { x: number; y: number }
): boolean {
  return pressCell !== null && pressCell.x === releaseCell.x && pressCell.y === releaseCell.y;
}

interface PressSnapshot {
  synced: boolean;
  connection: number | null;
  userId: number;
  logoutId: string | null;
  factionId: number;
  wsGen: number;
  liveViewGen: number;
}

function readPressSnapshot(
  stateRef: UseCanvasInteractionParams['stateRef'],
  wsGenRef: RefBox<number>,
  liveViewGenRef: RefBox<number> | undefined,
  boardSyncedRef?: RefBox<boolean>,
  boardSyncConnSeqRef?: RefBox<number | null>
): PressSnapshot {
  const user = stateRef.current.user;
  return {
    synced: boardSyncedRef?.current ?? true,
    connection: boardSyncConnSeqRef?.current ?? null,
    userId: user?.id ?? 0,
    logoutId: user?.logout_id ?? null,
    factionId: user?.faction_id ?? 0,
    wsGen: wsGenRef.current,
    liveViewGen: liveViewGenRef?.current ?? 0,
  };
}

function isSamePressSnapshot(a: PressSnapshot | null, b: PressSnapshot): boolean {
  return (
    a !== null &&
    a.userId === b.userId &&
    a.logoutId === b.logoutId &&
    a.factionId === b.factionId &&
    a.wsGen === b.wsGen &&
    a.liveViewGen === b.liveViewGen
  );
}

interface DragState {
  active: boolean;
  moved: boolean;
  startX: number;
  startY: number;
  lastX: number;
  lastY: number;
  pointerId: number;
  button: number;
  vx: number;
  vy: number;
  lastMoveAt: number;
  suppressMultiSelectClick: boolean;
  clickIntent: PointerClickIntent;
  pressCell: { x: number; y: number } | null;
  pressSnapshot: PressSnapshot | null;
}

/** 2本指ピンチから残り1本指へパンを継続するためのドラッグ状態を生成する */
function createContinuationDragState(
  pointerId: number,
  pt: { x: number; y: number }
): DragState {
  return {
    active: true,
    moved: true,
    startX: pt.x,
    startY: pt.y,
    lastX: pt.x,
    lastY: pt.y,
    pointerId,
    button: 0,
    vx: 0,
    vy: 0,
    lastMoveAt: performance.now(),
    suppressMultiSelectClick: false,
    clickIntent: 'pan',
    pressCell: null,
    pressSnapshot: null,
  };
}

/** pointercancel / lostpointercapture 時に慣性スクロールを停止すべきか判定する */
export function shouldStopPanInertiaOnPointerCancel(
  hadTrackedPointer: boolean,
  eventType: string
): boolean {
  return hadTrackedPointer || eventType === 'pointercancel';
}

/**
 * 盤面上のポインタ/マルチタッチ操作、ホイールズーム、ホバー inspect、単発アクション送信を管理するフック
 */
export function useCanvasInteraction(params: UseCanvasInteractionParams) {
  const {
    canvasRef,
    rendererRef,
    netWorkerRef,
    glContextStatus,
    glContextStatusRef,
    glContextLossSeqRef,
    liveViewGenRef,
    modalOpen,
    modalRef,
    boardSyncedRef,
    boardSyncConnSeqRef,
    developmentGenRef,
    stateRef,
    nextActionIdRef,
    wsGenRef,
    sentActionQueueRef,
    timelapseModeRef,
    readLiveCellForBatch,
    checkLiveOverseasCoastalAccess,
    readCellOwnerAndTerrain,
    clearHoverState,
    requestOverlayRedraw,
    openAuthModal,
    openFactionModal,
    setFactionSpawnCell,
    setPendingJoinFactionId,
    setPendingWar,
    setSelectedCell,
    addToast,
  } = params;

  const [isDragging, setIsDragging] = useState(false);

  const {
    lastMouseClientRef,
    syncMouseHoverAt,
    refreshHoverFromLastMouse,
  } = useCanvasInspect(params);

  const executeActionAt = useCallback(
    (x: number, y: number, info: HoverInfo | null) => {
      executeSingleCellAction(
        {
          netWorkerRef,
          glContextStatusRef,
          glContextLossSeqRef,
          liveViewGenRef,
          boardSyncedRef,
          boardSyncConnSeqRef,
          developmentGenRef,
          stateRef,
          nextActionIdRef,
          wsGenRef,
          sentActionQueueRef,
          readCellOwnerAndTerrain,
          readLiveCellForBatch,
          checkLiveOverseasCoastalAccess,
          openAuthModal,
          openFactionModal,
          setFactionSpawnCell,
          setPendingJoinFactionId,
          setPendingWar,
          setSelectedCell,
          addToast,
        },
        x,
        y,
        info
      );
    },
    [
      addToast,
      glContextStatusRef,
      glContextLossSeqRef,
      liveViewGenRef,
      boardSyncedRef,
      boardSyncConnSeqRef,
      developmentGenRef,
      netWorkerRef,
      nextActionIdRef,
      openAuthModal,
      openFactionModal,
      readCellOwnerAndTerrain,
      readLiveCellForBatch,
      checkLiveOverseasCoastalAccess,
      sentActionQueueRef,
      setFactionSpawnCell,
      setPendingJoinFactionId,
      setPendingWar,
      setSelectedCell,
      stateRef,
      wsGenRef,
    ]
  );

  const dragStateRef = useRef<DragState>({
    active: false,
    moved: false,
    startX: 0,
    startY: 0,
    lastX: 0,
    lastY: 0,
    pointerId: -1,
    button: 0,
    vx: 0,
    vy: 0,
    lastMoveAt: 0,
    suppressMultiSelectClick: false,
    clickIntent: 'none',
    pressCell: null,
    pressSnapshot: null,
  });
  const activePointersRef = useRef<Map<number, { x: number; y: number }>>(new Map());
  const pinchRef = useRef<PinchState | null>(null);
  const panInertiaRafRef = useRef<number | null>(null);
  const gestureEpochRef = useRef<number>(glContextLossSeqRef?.current ?? 0);

  const stopPanInertia = useCallback(() => {
    if (panInertiaRafRef.current !== null) {
      window.cancelAnimationFrame(panInertiaRafRef.current);
      panInertiaRafRef.current = null;
    }
  }, []);

  useEffect(() => stopPanInertia, [stopPanInertia]);

  useEffect(() => {
    const renderer = rendererRef.current;
    if (!renderer) return;
    renderer.onCssResize = () => {
      const pt = lastMouseClientRef.current;
      if (!pt || activePointersRef.current.size || timelapseModeRef.current) return;
      const rect = canvasRef.current?.getBoundingClientRect();
      if (rect && (pt.x < rect.left || pt.y < rect.top ||
          pt.x >= rect.left + rect.width || pt.y >= rect.top + rect.height)) {
        clearHoverState();
        return;
      }
      const pos = renderer.screenToBoard(pt.x, pt.y);
      if (pos.x === renderer.hoverX && pos.y === renderer.hoverY) return;
      // 古い HUD と応答を失効してから新しい位置を問い合わせる。
      clearHoverState();
      syncMouseHoverAt(pt.x, pt.y);
    };
    return () => { renderer.onCssResize = undefined; };
  }, [rendererRef, canvasRef, clearHoverState, syncMouseHoverAt, timelapseModeRef, lastMouseClientRef, stateRef.current.boardLoaded]);

  useEffect(() => {
    if (typeof document === 'undefined' || typeof document.addEventListener !== 'function') {
      return;
    }
    const onVisibilityChange = () => {
      if (document.hidden) {
        stopPanInertia();
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);
    return () => document.removeEventListener('visibilitychange', onVisibilityChange);
  }, [stopPanInertia]);

  const invalidateActiveGestures = (e?: PointerEvent) => {
    if (e) {
      try {
        const target = e.currentTarget as HTMLElement | null;
        if (target?.hasPointerCapture?.(e.pointerId)) {
          target.releasePointerCapture(e.pointerId);
        }
      } catch {
        // ignore
      }
      cancelAutoPaintPointer(params, e.pointerId);
      cancelMultiSelectPointer(params, e.pointerId);
      cancelCessionPointer(params, e.pointerId);
      cancelAbandonPointer(params, e.pointerId);
    }
    const pointers = activePointersRef.current;
    for (const pid of pointers.keys()) {
      cancelAutoPaintPointer(params, pid);
      cancelMultiSelectPointer(params, pid);
      cancelCessionPointer(params, pid);
      cancelAbandonPointer(params, pid);
    }
    pointers.clear();
    pinchRef.current = null;
    const ds = dragStateRef.current;
    ds.active = false;
    ds.moved = false;
    ds.pointerId = -1;
    ds.button = 0;
    ds.vx = 0;
    ds.vy = 0;
    ds.suppressMultiSelectClick = false;
    ds.pressCell = null;
    ds.pressSnapshot = null;
    stopPanInertia();
    setIsDragging(false);
    lastMouseClientRef.current = null;
    clearHoverState();
    if (glContextLossSeqRef !== undefined) {
      gestureEpochRef.current = glContextLossSeqRef.current;
    }
  };

  useEffect(() => {
    if (isGlContextBlocked(glContextStatus)) {
      invalidateActiveGestures();
    }
  }, [glContextStatus]);

  useEffect(() => {
    if (modalOpen) {
      invalidateActiveGestures();
    }
  }, [modalOpen]);

  const identityUserId = params.user?.id ?? 0;
  const identityLogoutId = params.user?.logout_id ?? null;
  const identityFactionId = params.user?.faction_id ?? 0;
  const prevIdentityRef = useRef({
    userId: identityUserId,
    logoutId: identityLogoutId,
    factionId: identityFactionId,
  });
  useEffect(() => {
    const prev = prevIdentityRef.current;
    if (
      prev.userId !== identityUserId ||
      prev.logoutId !== identityLogoutId ||
      prev.factionId !== identityFactionId
    ) {
      prevIdentityRef.current = {
        userId: identityUserId,
        logoutId: identityLogoutId,
        factionId: identityFactionId,
      };
      invalidateActiveGestures();
    }
  }, [identityUserId, identityLogoutId, identityFactionId]);
  const isRenderInteractive = () =>
    !glContextStatusRef || glContextStatusRef.current === 'ok';

  const cancelAllGestures = () => {
    invalidateActiveGestures();
    dragStateRef.current.clickIntent = 'none';
    params.autoPaintRectDragRef.current = null;
    params.autoPaintRectTransformRef.current = null;
    params.autoPaintCellStrokeRef.current = null;
    params.cessionRectDragRef.current = null;
    params.cessionCellStrokeRef.current = null;
    params.multiSelectRectDragRef.current = null;
    params.multiSelectCellStrokeRef.current = null;
    requestOverlayRedraw();
  };

  const startPanInertia = useCallback(
    (initVx: number, initVy: number) => {
      stopPanInertia();
      if (
        (typeof document !== 'undefined' && document.hidden) ||
        (typeof window !== 'undefined' &&
          typeof window.matchMedia === 'function' &&
          window.matchMedia('(prefers-reduced-motion: reduce)').matches)
      ) {
        return;
      }
      const initRenderer = rendererRef.current;
      if (!initRenderer) return;
      let vx = initVx;
      let vy = initVy;
      let lastAt = performance.now();
      // 外部操作（ミニマップ・focusOn・zoomAt・fitBoard等）でカメラが変更されたら慣性を自動停止する
      let expectedCx = initRenderer.camera.cx;
      let expectedCy = initRenderer.camera.cy;
      let expectedZoom = initRenderer.camera.zoom;
      const tick = (now: number) => {
        const renderer = rendererRef.current;
        if (
          !renderer ||
          (typeof document !== 'undefined' && document.hidden) ||
          renderer.camera.cx !== expectedCx ||
          renderer.camera.cy !== expectedCy ||
          renderer.camera.zoom !== expectedZoom
        ) {
          panInertiaRafRef.current = null;
          return;
        }
        const dt = now - lastAt;
        lastAt = now;
        const step = stepPanInertia(vx, vy, dt);
        if (Math.abs(step.dx) > 0.01 || Math.abs(step.dy) > 0.01) {
          renderer.panBy(step.dx, step.dy);
          expectedCx = renderer.camera.cx;
          expectedCy = renderer.camera.cy;
          expectedZoom = renderer.camera.zoom;
        }
        vx = step.vx;
        vy = step.vy;
        if (step.done) {
          panInertiaRafRef.current = null;
          return;
        }
        panInertiaRafRef.current = window.requestAnimationFrame(tick);
      };
      panInertiaRafRef.current = window.requestAnimationFrame(tick);
    },
    [rendererRef, stopPanInertia]
  );

  const isModalOpenNow = () => Boolean(modalOpen) || Boolean(modalRef?.current);

  const handlePointerDown = (e: PointerEvent) => {
    if (isGlContextBlocked(glContextStatusRef?.current) || isModalOpenNow()) return;
    if (
      glContextLossSeqRef !== undefined &&
      gestureEpochRef.current !== glContextLossSeqRef.current
    ) {
      invalidateActiveGestures();
    }
    stopPanInertia();
    // マウス操作時は左クリックまたは中クリック（パン）を受け付ける
    if (e.pointerType === 'mouse' && e.button !== 0 && e.button !== 1) return;
    if (e.pointerType === 'mouse' && e.button === 1) {
      e.preventDefault();
    }
    try {
      (e.currentTarget as HTMLElement | null)?.setPointerCapture?.(e.pointerId);
    } catch {
      // キャプチャ不可のポインターは無視
    }

    const pointers = activePointersRef.current;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    if (pointers.size === 2) {
      // 2本指ピンチ開始時は進行中の範囲編集・複数選択ドラッグを中断してピンチへ移行する
      interruptAutoPaintForPinch(params);
      interruptCessionForPinch(params);
      interruptAbandonForPinch(params);
      interruptMultiSelectForPinch(params);
      pinchRef.current = computePinchState(pointers);
      dragStateRef.current.active = false;
      dragStateRef.current.moved = true;
      setIsDragging(true);
      requestOverlayRedraw();
      return;
    }

    if (pointers.size === 1) {
      const isMiddleMouse = e.pointerType === 'mouse' && e.button === 1;
      if (
        handleAutoPaintPointerDown(params, e, isMiddleMouse) ||
        handleCessionPointerDown(params, e, isMiddleMouse) ||
        handleAbandonPointerDown(params, e, isMiddleMouse) ||
        handleMultiSelectPointerDown(params, e, isMiddleMouse)
      ) {
        return;
      }
      const pressPos = rendererRef.current?.screenToBoard(e.clientX, e.clientY) ?? null;
      dragStateRef.current = {
        active: true,
        moved: false,
        startX: e.clientX,
        startY: e.clientY,
        lastX: e.clientX,
        lastY: e.clientY,
        pointerId: e.pointerId,
        button: e.pointerType === 'mouse' ? e.button : 0,
        vx: 0,
        vy: 0,
        lastMoveAt: performance.now(),
        suppressMultiSelectClick: shouldSuppressMultiSelectClick(params, isMiddleMouse),
        clickIntent: resolvePointerClickIntent(params, isMiddleMouse),
        pressCell: pressPos ? { x: pressPos.x, y: pressPos.y } : null,
        pressSnapshot: readPressSnapshot(stateRef, wsGenRef, liveViewGenRef, boardSyncedRef, boardSyncConnSeqRef),
      };
    }
  };

  const handlePointerCancel = (e: PointerEvent) => {
    try {
      const target = e.currentTarget as HTMLElement | null;
      if (target?.hasPointerCapture?.(e.pointerId)) {
        target.releasePointerCapture(e.pointerId);
      }
    } catch {
      // ignore
    }
    const pointers = activePointersRef.current;
    const hadPointer = pointers.delete(e.pointerId);
    if (hadPointer) {
      if (pointers.size >= 2) {
        // 3本指→2本指復帰時に現在の2指でピンチ基準を再初期化する
        pinchRef.current = computePinchState(pointers);
      } else {
        pinchRef.current = null;
      }
    }
    cancelAutoPaintPointer(params, e.pointerId);
    cancelMultiSelectPointer(params, e.pointerId);
    cancelCessionPointer(params, e.pointerId);
    cancelAbandonPointer(params, e.pointerId);
    if (dragStateRef.current.pointerId === e.pointerId) {
      dragStateRef.current.active = false;
      dragStateRef.current.pointerId = -1;
      dragStateRef.current.button = 0;
      dragStateRef.current.suppressMultiSelectClick = false;
      dragStateRef.current.clickIntent = 'none';
      dragStateRef.current.pressCell = null;
    }
    if (hadPointer && pointers.size === 1) {
      const [remId, remPt] = Array.from(pointers.entries())[0];
      dragStateRef.current = createContinuationDragState(remId, remPt);
    }
    if (pointers.size === 0) {
      if (shouldStopPanInertiaOnPointerCancel(hadPointer, e.type)) {
        stopPanInertia();
      }
      setIsDragging(false);
    }
    if (e.type === 'pointercancel' && e.pointerType === 'mouse') {
      lastMouseClientRef.current = null;
      clearHoverState();
    }
  };

  const handlePointerMove = (e: PointerEvent) => {
    if (isGlContextBlocked(glContextStatusRef?.current)) {
      invalidateActiveGestures(e);
      return;
    }
    const isStaleGesture =
      glContextLossSeqRef !== undefined &&
      gestureEpochRef.current !== glContextLossSeqRef.current;
    if (isStaleGesture) {
      invalidateActiveGestures(e);
      // 喪失前から押し続けていたドラッグは破棄して終了し、復旧後の押下なしマウス移動はホバー更新へ進める
      if (e.pointerType !== 'mouse' || e.buttons !== 0) {
        return;
      }
    }
    const renderer = rendererRef.current;
    if (!renderer) return;

    const pointers = activePointersRef.current;
    if (pointers.has(e.pointerId)) {
      pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    }

    // 2本指ピンチズーム & パン
    if (pointers.size >= 2) {
      pinchRef.current = movePinch(renderer, pointers, pinchRef.current, 0.002);
      return;
    }

    if (
      handleAutoPaintPointerMove(params, e, renderer) ||
      handleCessionPointerMove(params, e, renderer) ||
      handleAbandonPointerMove(params, e, renderer) ||
      handleMultiSelectPointerMove(params, e, renderer)
    ) {
      if (e.pointerType === 'mouse') {
        lastMouseClientRef.current = { x: e.clientX, y: e.clientY };
        syncMouseHoverAt(e.clientX, e.clientY);
      }
      return;
    }

    const ds = dragStateRef.current;
    if (ds.active && ds.pointerId === e.pointerId) {
      const expectedMask = ds.button === 1 ? 4 : 1;
      if (e.pointerType === 'mouse' && (e.buttons & expectedMask) === 0) {
        handlePointerCancel(e);
        return;
      }
      const dx = e.clientX - ds.lastX;
      const dy = e.clientY - ds.lastY;
      const dragThreshold = getDragStartThresholdPx(e.pointerType);
      if (!ds.moved && Math.hypot(e.clientX - ds.startX, e.clientY - ds.startY) > dragThreshold) {
        ds.moved = true;
        setIsDragging(true);
        if (e.pointerType === 'mouse') {
          clearHoverState();
        }
      }
      if (ds.moved) {
        renderer.panBy(dx, dy);
      }
      if (e.pointerType !== 'mouse') {
        const now = performance.now();
        if (ds.moved) {
          const v = updatePanVelocity(ds.vx, ds.vy, dx, dy, now - ds.lastMoveAt);
          ds.vx = v.vx;
          ds.vy = v.vy;
        }
        ds.lastMoveAt = now;
      }
      ds.lastX = e.clientX;
      ds.lastY = e.clientY;
    }

    // マウス操作時のみリアルタイムホバー更新（ドラッグ中やタイムラプス中は不要な inspect を抑制）
    if (e.pointerType === 'mouse') {
      lastMouseClientRef.current = { x: e.clientX, y: e.clientY };
      const isPanDragging = ds.active && ds.moved;
      syncAutoPaintHoverHandle(params, e, isPanDragging);
      if (!timelapseModeRef.current && !isPanDragging) {
        syncMouseHoverAt(e.clientX, e.clientY);
      }
    }
  };

  const handlePointerUp = (e: PointerEvent) => {
    const isStaleGesture =
      glContextLossSeqRef !== undefined &&
      gestureEpochRef.current !== glContextLossSeqRef.current;
    if (isGlContextBlocked(glContextStatusRef?.current) || isStaleGesture || isModalOpenNow()) {
      invalidateActiveGestures(e);
      return;
    }
    // 未登録の非左/非中クリックマウスボタン解除は無視し、登録済みポインターは必ず解放する
    if (
      e.pointerType === 'mouse' &&
      e.button !== 0 &&
      e.button !== 1 &&
      !activePointersRef.current.has(e.pointerId)
    ) {
      return;
    }
    try {
      const target = e.currentTarget as HTMLElement | null;
      if (target?.hasPointerCapture?.(e.pointerId)) {
        target.releasePointerCapture(e.pointerId);
      }
    } catch {
      // ignore
    }

    const pointers = activePointersRef.current;
    const hadPointer = pointers.delete(e.pointerId);
    if (!hadPointer) {
      // 未登録・旧世代の pointerup では他の追跡中ポインター（新規タップ等）の状態を変えずに終了する
      return;
    }
    if (pointers.size >= 2) {
      // 3本指→2本指復帰時に現在の2指でピンチ基準を再初期化する
      pinchRef.current = computePinchState(pointers);
    } else {
      pinchRef.current = null;
    }

    const ds = dragStateRef.current;
    const wasDraggingMouse =
      e.pointerType === 'mouse' && ds.active && ds.pointerId === e.pointerId && ds.moved;
    const wasDraggingTouch =
      e.pointerType !== 'mouse' && ds.active && ds.pointerId === e.pointerId && ds.moved;
    const releaseVx = ds.vx;
    const releaseVy = ds.vy;
    const releaseIdleMs = performance.now() - ds.lastMoveAt;
    const wasClick =
      ds.active &&
      ds.pointerId === e.pointerId &&
      !ds.moved &&
      (e.pointerType !== 'mouse' || e.button === 0);
    const suppressedMultiSelectClick =
      ds.pointerId === e.pointerId && ds.suppressMultiSelectClick;
    const pressClickIntent: PointerClickIntent =
      ds.pointerId === e.pointerId ? ds.clickIntent : 'none';
    const pressCell = ds.pointerId === e.pointerId ? ds.pressCell : null;
    const pressSnapshot = ds.pointerId === e.pointerId ? ds.pressSnapshot : null;
    if (ds.pointerId === e.pointerId) {
      ds.active = false;
      ds.pointerId = -1;
      ds.button = 0;
      ds.vx = 0;
      ds.vy = 0;
      ds.suppressMultiSelectClick = false;
      ds.clickIntent = 'none';
      ds.pressCell = null;
      ds.pressSnapshot = null;
    }
    // 2本指ピンチから片方の指を離した場合、残りの1本指でパンを継続できるようにする
    if (pointers.size === 1) {
      const [remId, remPt] = Array.from(pointers.entries())[0];
      dragStateRef.current = createContinuationDragState(remId, remPt);
    }
    if (pointers.size === 0) {
      setIsDragging(false);
      if (wasDraggingTouch && shouldStartPanInertia(releaseVx, releaseVy, releaseIdleMs)) {
        startPanInertia(releaseVx, releaseVy);
      }
    }

    if (wasDraggingMouse) {
      const overCanvas =
        canvasRef.current !== null &&
        document.elementFromPoint(e.clientX, e.clientY) === canvasRef.current;
      if (overCanvas) {
        lastMouseClientRef.current = { x: e.clientX, y: e.clientY };
        syncMouseHoverAt(e.clientX, e.clientY);
      } else {
        lastMouseClientRef.current = null;
        clearHoverState();
      }
    }

    if (!isRenderInteractive()) {
      return;
    }

    if (
      handleAutoPaintPointerUp(params, e) ||
      handleCessionPointerUp(params, e) ||
      handleAbandonPointerUp(params, e) ||
      handleMultiSelectPointerUp(params, e)
    ) {
      return;
    }

    if (!wasClick || timelapseModeRef.current) return;
    if (
      !isSamePressSnapshot(pressSnapshot, readPressSnapshot(stateRef, wsGenRef, liveViewGenRef, boardSyncedRef, boardSyncConnSeqRef))
    ) {
      return;
    }
    if (!shouldExecutePointerClick(pressClickIntent, resolvePointerClickIntent(params, false))) {
      return;
    }
    const renderer = rendererRef.current;
    if (!renderer) return;
    const bw = stateRef.current.boardWidth;
    const bh = stateRef.current.boardHeight;
    const pos = renderer.screenToBoard(e.clientX, e.clientY);
    if (pos.x < 0 || pos.x >= bw || pos.y < 0 || pos.y >= bh) return;
    if (!isSamePointerClickCell(pressCell, pos)) return;

    if (handleAutoPaintClick(params, pos)) {
      return;
    }

    const isTouch = e.pointerType === 'touch' || e.pointerType === 'pen';
    if (isMultiSelectPanClick(params, suppressedMultiSelectClick)) {
      return;
    }

    if (handleCessionClick(params, pos)) {
      return;
    }

    if (handleMultiSelectClusterClick(params, pos)) return;
    // 閲覧・選択は維持し、押下時と同じ同期済み接続だけで送信する。
    handleNormalBoardClick(params, pos, isTouch, (...args) => {
      if (pressSnapshot?.synced && (boardSyncedRef?.current ?? true) &&
          pressSnapshot.connection === (boardSyncConnSeqRef?.current ?? null)) executeActionAt(...args);
    });
  };

  const handleWheel = (e: WheelEvent) => {
    if (isGlContextBlocked(glContextStatusRef?.current)) return;
    stopPanInertia();
    e.preventDefault();
    const factor = computeWheelZoomFactor(e.deltaY, e.deltaMode, e.ctrlKey);
    if (factor === null) return;
    rendererRef.current?.zoomAt(e.clientX, e.clientY, factor);
    lastMouseClientRef.current = { x: e.clientX, y: e.clientY };
    syncMouseHoverAt(e.clientX, e.clientY);
  };

  const handlePointerLeave = (e: PointerEvent) => {
    if (e.pointerType === 'mouse') {
      lastMouseClientRef.current = null;
      clearHoverState();
    }
  };

  return {
    isDragging,
    cancelAllGestures,
    refreshHoverFromLastMouse,
    executeActionAt,
    handlePointerDown,
    handlePointerMove,
    handlePointerUp,
    handlePointerCancel,
    handlePointerLeave,
    handleWheel,
  };
}

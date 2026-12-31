import { describe, expect, it, vi } from 'vitest';
import {
  getGlContextBlockedMessage,
  type GlContextStatus,
  guardGlContextAction,
  isGlContextBlocked,
} from './glContextGuard';
import {
  executeSingleCellAction,
  type ExecuteSingleCellActionDeps,
} from './canvasInteraction/singleCellAction';
import { useKeyboardShortcuts, type UseKeyboardShortcutsParams } from './useKeyboardShortcuts';
import { useCanvasInteraction, type UseCanvasInteractionParams } from './useCanvasInteraction';

const effectCleanups: Array<() => void> = [];
let keydownListeners: Array<(e: KeyboardEvent) => void> = [];

vi.mock('preact/hooks', () => ({
  useCallback: <T>(fn: T) => fn,
  useRef: <T>(current: T) => ({ current }),
  useState: <T>(initial: T | (() => T)) => [
    typeof initial === 'function' ? (initial as () => T)() : initial,
    vi.fn(),
  ],
  useEffect: (fn: () => void | (() => void)) => {
    const cleanup = fn();
    if (typeof cleanup === 'function') effectCleanups.push(cleanup);
  },
}));

function makeKeyboardEvent(
  key: string,
  opts: { target?: Partial<HTMLElement> } = {}
): { event: KeyboardEvent; preventDefault: ReturnType<typeof vi.fn> } {
  const preventDefault = vi.fn();
  const target = {
    tagName: 'BODY',
    isContentEditable: false,
    closest: () => null,
    ...opts.target,
  };
  const event = {
    key,
    keyCode: 0,
    isComposing: false,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target,
    preventDefault,
  } as unknown as KeyboardEvent;
  return { event, preventDefault };
}

describe('WebGL コンテキスト喪失・復元失敗時の操作ガード', () => {
  it('共通ガードは lost / failed をブロックし ok を許可する', () => {
    expect(isGlContextBlocked('ok')).toBe(false);
    expect(isGlContextBlocked('lost')).toBe(true);
    expect(isGlContextBlocked('failed')).toBe(true);
    expect(getGlContextBlockedMessage('ok')).toBeNull();
    expect(getGlContextBlockedMessage('lost')).toContain('中断');
    expect(getGlContextBlockedMessage('failed')).toContain('再読み込み');

    const addToast = vi.fn();
    expect(guardGlContextAction('lost', addToast)).toBe(true);
    expect(addToast).toHaveBeenCalledTimes(1);
    expect(guardGlContextAction('ok', addToast)).toBe(false);
    expect(addToast).toHaveBeenCalledTimes(1);
  });

  it('単発塗りは lost / failed 中に送信されず、ok 復旧後に送信できる', () => {
    const postMessage = vi.fn();
    const addToast = vi.fn();
    const glContextStatusRef = { current: 'lost' as GlContextStatus };
    const sentActionQueueRef = { current: [] as unknown[] };
    const deps = {
      netWorkerRef: { current: { postMessage } },
      glContextStatusRef,
      stateRef: {
        current: {
          user: { id: 1, faction_id: 1, ap: 10, permissions: { can_recolor: true } },
          factions: [{ id: 1 }],
          diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: { x: 2, y: 3 },
          confirmTapMode: true,
        },
      },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef,
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => true,
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      addToast,
    } as unknown as ExecuteSingleCellActionDeps;

    executeSingleCellAction(deps, 2, 3, null);
    expect(postMessage).not.toHaveBeenCalled();
    expect(sentActionQueueRef.current).toHaveLength(0);

    glContextStatusRef.current = 'failed';
    executeSingleCellAction(deps, 2, 3, null);
    expect(postMessage).not.toHaveBeenCalled();

    glContextStatusRef.current = 'ok';
    executeSingleCellAction(deps, 2, 3, null);
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(sentActionQueueRef.current).toHaveLength(1);
  });

  it('キーボード操作は lost / failed 中の Enter 単発・一括実行を止め、Escape キャンセル・再読込ボタン・復旧後操作を維持する', () => {
    keydownListeners = [];
    const origWindow = globalThis.window;
    const addEventListener = vi.fn((type: string, fn: (e: KeyboardEvent) => void) => {
      if (type === 'keydown') keydownListeners.push(fn);
    });
    const removeEventListener = vi.fn();
    (globalThis as unknown as { window: unknown }).window = {
      addEventListener,
      removeEventListener,
      innerWidth: 1280,
      innerHeight: 720,
    };

    try {
      const glContextStatusRef = { current: 'lost' as GlContextStatus };
      const executeSelectedCell = vi.fn();
      const handleRequestExecuteMultiSelect = vi.fn();
      const handleCancelMultiSelectRun = vi.fn();
      const multiSelectActiveRef = { current: false };
      const multiSelectRunningRef = { current: false };
      const multiSelectCellsRef = { current: new Map([[1, { x: 1, y: 1 }]]) };

      const params = {
        rendererRef: { current: null },
        glContextStatusRef,
        reducedMotionRef: { current: false },
        stateRef: {
          current: {
            actionMode: 0,
            confirmTapMode: true,
            user: { id: 1, faction_id: 1, permissions: { can_recolor: true } },
          },
        },
        user: { id: 1, faction_id: 1, permissions: { can_declare_war: true, can_recolor: true } },
        modal: null,
        pendingWar: null,
        pendingJoinFactionId: null,
        pendingBatchWar: null,
        cessionConfirm: null,
        mapSettingsOpen: false,
        mobileMenuOpen: false,
        paintPaletteOpen: false,
        eyedropperActive: false,
        selectedCell: { x: 4, y: 5 },
        pinnedFactionId: 0,
        timelapseMode: false,
        timelapseShortcutsOpen: false,
        timelapseControls: { handleKey: () => false },
        notifModalBusyRef: { current: false },
        autoPaintModalCloseRef: { current: null },
        multiSelectActiveRef,
        multiSelectRunningRef,
        multiSelectSpacePanRef: { current: false },
        multiSelectCellsRef,
        multiSelectPlanRef: { current: null },
        multiSelectPlanPendingRef: { current: false },
        autoPaintEditActiveRef: { current: false },
        autoPaintSavingRef: { current: false },
        autoPaintEditToolRef: { current: 'rect' },
        autoPaintPrevDrawToolRef: { current: 'rect' },
        autoPaintSpacePanRef: { current: false },
        autoPaintSelectedRectIndexRef: { current: null },
        autoPaintDraftRef: { current: null },
        cessionEditActiveRef: { current: false },
        cessionSpacePanRef: { current: false },
        cessionBusyRef: { current: false },
        cessionPreviewRef: { current: null },
        cessionSelectedKeysRef: { current: new Set() },
        factionSpawnPickActiveRef: { current: false },
        highlightedLogAreaRef: { current: null },
        selectedInfoRef: { current: null },
        refreshHoverFromLastMouseRef: { current: vi.fn() },
        setCessionConfirm: vi.fn(),
        setPendingBatchWar: vi.fn(),
        setAutoPaintEditTool: vi.fn(),
        changeAutoPaintEditorTool: vi.fn(),
        closeModal: vi.fn(),
        openFactionModal: vi.fn(),
        openModalByShortcut: vi.fn(),
        toggleTimelapse: vi.fn(),
        toggleShowBorders: vi.fn(() => true),
        toggleShowCoreMarker: vi.fn(() => true),
        toggleShowFactionNames: vi.fn(() => true),
        toggleShowGrid: vi.fn(() => true),
        toggleShowMinimap: vi.fn(() => true),
        toggleSoundMuted: vi.fn(() => false),
        executeSelectedCell,
        setPendingWar: vi.fn(),
        setPendingJoinFactionId: vi.fn(),
        setMapSettingsOpen: vi.fn(),
        setMobileMenuOpen: vi.fn(),
        setEyedropperActive: vi.fn(),
        setFactionSpawnPickActive: vi.fn(),
        setSelectedCell: vi.fn(),
        setPinnedFactionId: vi.fn(),
        clearHighlightedLogArea: vi.fn(),
        setTimelapseSpeed: vi.fn(),
        toggleTimelapseLeaderboard: vi.fn(),
        setTimelapseShortcutsOpen: vi.fn(),
        setShowFactionNames: vi.fn(),
        setAutoPaintSpacePan: vi.fn(),
        setAutoPaintSelectedRectIndex: vi.fn(),
        setCessionEditTool: vi.fn(),
        setCessionSpacePan: vi.fn(),
        setMultiSelectTool: vi.fn(),
        setMultiSelectSpacePan: vi.fn(),
        setOverlayMode: vi.fn(),
        setPaintPaletteOpen: vi.fn(),
        setActionMode: vi.fn(),
        setConfirmTapMode: vi.fn(),
        clearHoverState: vi.fn(),
        notifyInspectListeners: vi.fn(),
        requestOverlayRedraw: vi.fn(),
        closeTimelapse: vi.fn(),
        focusFaction: vi.fn(),
        exitAutoPaintEditMode: vi.fn(),
        handleAutoPaintUndo: vi.fn(),
        handleAutoPaintRedo: vi.fn(),
        commitAutoPaintTargetsChange: vi.fn(),
        enterMultiSelectWithReset: vi.fn(),
        exitMultiSelectMode: vi.fn(),
        clearMultiSelectCells: vi.fn(),
        removeSkippedFromMultiSelect: vi.fn(),
        handleRequestExecuteMultiSelect,
        handleCancelMultiSelectRun,
        exitCessionMode: vi.fn(),
        clearCessionSelection: vi.fn(),
        resetCessionState: vi.fn(),
        addToast: vi.fn(),
      } as unknown as UseKeyboardShortcutsParams;
      useKeyboardShortcuts(params);

      expect(keydownListeners.length).toBeGreaterThan(0);
      const onKeyDown = keydownListeners[keydownListeners.length - 1];

      // 1) lost 中は Enter で単発塗りが走らず、再読込ボタン等のデフォルト動作も阻害しない
      const enterSingle = makeKeyboardEvent('Enter');
      onKeyDown(enterSingle.event);
      expect(executeSelectedCell).not.toHaveBeenCalled();
      expect(enterSingle.preventDefault).not.toHaveBeenCalled();

      // 2) failed 中は一括塗り Enter も走らない
      glContextStatusRef.current = 'failed';
      multiSelectActiveRef.current = true;
      const enterBatch = makeKeyboardEvent('Enter');
      onKeyDown(enterBatch.event);
      expect(handleRequestExecuteMultiSelect).not.toHaveBeenCalled();
      expect(enterBatch.preventDefault).not.toHaveBeenCalled();

      // 3) lost / failed 中でも Escape による実行キャンセルは維持される
      multiSelectRunningRef.current = true;
      const esc = makeKeyboardEvent('Escape');
      onKeyDown(esc.event);
      expect(handleCancelMultiSelectRun).toHaveBeenCalledTimes(1);

      // 4) ok に復旧したら一括塗り・単発塗りとも Enter で実行できる
      multiSelectRunningRef.current = false;
      glContextStatusRef.current = 'ok';
      const enterBatchOk = makeKeyboardEvent('Enter');
      onKeyDown(enterBatchOk.event);
      expect(handleRequestExecuteMultiSelect).toHaveBeenCalledTimes(1);
      expect(enterBatchOk.preventDefault).toHaveBeenCalledTimes(1);

      multiSelectActiveRef.current = false;
      const enterSingleOk = makeKeyboardEvent('Enter');
      onKeyDown(enterSingleOk.event);
      expect(executeSelectedCell).toHaveBeenCalledWith(4, 5);
      expect(enterSingleOk.preventDefault).toHaveBeenCalledTimes(1);

      // 復旧後にタイムラプスへ移ると、6 キーで同盟表示に切り替わる
      const setOverlayMode = vi.fn();
      useKeyboardShortcuts({ ...params, timelapseMode: true, setOverlayMode });
      keydownListeners[keydownListeners.length - 1](makeKeyboardEvent('6').event);
      expect(setOverlayMode).toHaveBeenCalledOnce();
      expect(setOverlayMode.mock.calls[0][0](0)).toBe(4);
    } finally {
      for (const cleanup of effectCleanups.splice(0)) cleanup();
      (globalThis as unknown as { window: unknown }).window = origWindow;
    }
  });

  it('捕捉済みポインターは描画喪失時にキャンセルされ、復旧後に再びクリック塗りできる', () => {
    const postMessage = vi.fn();
    const releasePointerCapture = vi.fn();
    const setPointerCapture = vi.fn();
    const glContextStatusRef = { current: 'ok' as GlContextStatus };
    const glContextLossSeqRef = { current: 0 };
    const sentActionQueueRef = { current: [] as unknown[] };

    const interaction = useCanvasInteraction({
      canvasRef: { current: null },
      rendererRef: {
        current: {
          screenToBoard: () => ({ x: 3, y: 4 }),
          camera: { cx: 10, cy: 10, zoom: 10 },
          panBy: vi.fn(),
          zoomAt: vi.fn(),
        },
      },
      buffersRef: { current: null },
      logicWorkerRef: { current: null },
      netWorkerRef: { current: { postMessage } },
      glContextStatusRef,
      glContextLossSeqRef,
      stateRef: {
        current: {
          boardWidth: 20,
          boardHeight: 20,
          boardLoaded: true,
          user: { id: 1, faction_id: 1, ap: 10, permissions: { can_recolor: true } },
          factions: [{ id: 1 }],
          diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: null,
          confirmTapMode: false,
        },
      },
      user: { id: 1, faction_id: 1, permissions: { can_declare_war: true, can_recolor: true } },
      factions: [{ id: 1 }],
      diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
      season: { phase: 'active' },
      actionMode: 0,
      selectedColorId: 1,
      selectedCell: null,
      pinnedFactionId: 0,
      pendingWar: null,
      pendingWarRef: { current: null },
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      pendingWarInspectReqIdRef: { current: 0 },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef,
      refreshHoverFromLastMouseRef: { current: vi.fn() },
      refreshActiveInspectRef: { current: vi.fn() },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      autoPaintSavingRef: { current: false },
      autoPaintEditToolRef: { current: 'rect' },
      autoPaintSpacePanRef: { current: false },
      autoPaintDraftRef: { current: null },
      autoPaintBrushColorRef: { current: 0 },
      autoPaintCaptureColorModeRef: { current: 'current' },
      autoPaintCaptureMergeModeRef: { current: 'overwrite' },
      autoPaintCaptureSelectModeRef: { current: 'all' },
      autoPaintSelectedRectIndexRef: { current: null },
      autoPaintRectDragRef: { current: { active: false, pointerId: -1, startX: 0, startY: 0, curX: 0, curY: 0 } },
      autoPaintRectTransformRef: { current: null },
      autoPaintCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'paint', visited: new Set(), lastX: 0, lastY: 0, changes: new Map(), snapshotTargets: null, movedCell: false } },
      autoPaintUndoStackRef: { current: [] },
      autoPaintRedoStackRef: { current: [] },
      setAutoPaintSelectedRectIndex: vi.fn(),
      setAutoPaintHoverHandle: vi.fn(),
      syncAutoPaintHistoryCounts: vi.fn(),
      commitAutoPaintTargetsChange: vi.fn(),
      hitTestSelectedAutoPaintRectHandle: vi.fn(() => null),
      computeTransformedAutoPaintRect: vi.fn(),
      applyAutoPaintCellStrokeBatch: vi.fn(),
      finishAutoPaintCellStroke: vi.fn(),
      pickAutoPaintBrushAt: vi.fn(),
      applyAutoPaintEraseAt: vi.fn(),
      cessionEditActiveRef: { current: false },
      cessionEditDirectionRef: { current: 'give' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set() },
      cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: { current: new Set() },
      cessionRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      cessionCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Set(), movedCell: false } },
      cessionPreviewRef: { current: null },
      readRawCellsSnapshot: vi.fn(() => null),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: vi.fn(),
      multiSelectActiveRef: { current: false },
      multiSelectRunningRef: { current: false },
      multiSelectToolRef: { current: 'cell' },
      multiSelectSpacePanRef: { current: false },
      multiSelectCellsRef: { current: new Map() },
      multiSelectRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      multiSelectCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Map(), startedAt: 0, movedCell: false, lastSoundAt: 0, limitNotified: false } },
      setMultiSelectCells: vi.fn(),
      addMultiSelectCells: vi.fn(),
      removeMultiSelectCells: vi.fn(),
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => true,
      factionSpawnPickActiveRef: { current: false },
      setFactionSpawnPickActive: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
      pickColorAt: vi.fn(),
      clearHoverState: vi.fn(),
      notifyInspectListeners: vi.fn(),
      syncRendererHoverVisuals: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      setPinnedFactionId: vi.fn(),
      addToast: vi.fn(),
    } as unknown as UseCanvasInteractionParams);

    const makePointerEvent = (type: string) =>
      ({
        type,
        pointerId: 7,
        pointerType: 'mouse',
        button: 0,
        buttons: 1,
        clientX: 100,
        clientY: 120,
        preventDefault: vi.fn(),
        currentTarget: {
          setPointerCapture,
          hasPointerCapture: () => true,
          releasePointerCapture,
        },
      }) as unknown as PointerEvent;

    // 正常時にポインター押下 → 喪失→復旧をまたいで解放しても古い押下は確定しない
    interaction.handlePointerDown(makePointerEvent('pointerdown'));
    expect(setPointerCapture).toHaveBeenCalledWith(7);

    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current += 1;
    glContextStatusRef.current = 'ok';
    interaction.handlePointerUp(makePointerEvent('pointerup'));
    expect(releasePointerCapture).toHaveBeenCalledWith(7);
    expect(postMessage).not.toHaveBeenCalled();

    // 復旧後に新しく開始したクリック塗りだけが1回通る
    interaction.handlePointerDown(makePointerEvent('pointerdown'));
    interaction.handlePointerUp(makePointerEvent('pointerup'));
    expect(postMessage).toHaveBeenCalledTimes(1);
  });

  it('WebGL復旧後はクリック(pointerdown)なしでも押下なしマウス移動で座標・AP見積もり・ハンドル表示が復帰する', () => {
    const logicPostMessage = vi.fn();
    const setAutoPaintHoverHandle = vi.fn();
    const hitTestSelectedAutoPaintRectHandle = vi.fn(() => 'se' as const);
    const glContextStatusRef = { current: 'ok' as GlContextStatus };
    const glContextLossSeqRef = { current: 0 };

    const interaction = useCanvasInteraction({
      canvasRef: { current: null },
      rendererRef: {
        current: {
          screenToBoard: () => ({ x: 6, y: 7 }),
          camera: { cx: 10, cy: 10, zoom: 10 },
          panBy: vi.fn(),
          zoomAt: vi.fn(),
        },
      },
      buffersRef: { current: null },
      logicWorkerRef: { current: { postMessage: logicPostMessage } },
      netWorkerRef: { current: { postMessage: vi.fn() } },
      glContextStatusRef,
      glContextLossSeqRef,
      stateRef: {
        current: {
          boardWidth: 20,
          boardHeight: 20,
          boardLoaded: true,
          user: { id: 1, faction_id: 1, ap: 10, permissions: { can_recolor: true, can_declare_war: true } },
          factions: [{ id: 1 }],
          diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: null,
          confirmTapMode: false,
        },
      },
      user: { id: 1, faction_id: 1, permissions: { can_declare_war: true, can_recolor: true } },
      factions: [{ id: 1 }],
      diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
      season: { phase: 'active' },
      actionMode: 0,
      selectedColorId: 1,
      selectedCell: null,
      pinnedFactionId: 0,
      pendingWar: null,
      pendingWarRef: { current: null },
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      pendingWarInspectReqIdRef: { current: 0 },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      refreshHoverFromLastMouseRef: { current: vi.fn() },
      refreshActiveInspectRef: { current: vi.fn() },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: true },
      autoPaintSavingRef: { current: false },
      autoPaintEditToolRef: { current: 'rect' },
      autoPaintSpacePanRef: { current: false },
      autoPaintDraftRef: { current: null },
      autoPaintBrushColorRef: { current: 0 },
      autoPaintCaptureColorModeRef: { current: 'current' },
      autoPaintCaptureMergeModeRef: { current: 'overwrite' },
      autoPaintCaptureSelectModeRef: { current: 'all' },
      autoPaintSelectedRectIndexRef: { current: 0 },
      autoPaintRectDragRef: { current: { active: false, pointerId: -1, startX: 0, startY: 0, curX: 0, curY: 0 } },
      autoPaintRectTransformRef: { current: null },
      autoPaintCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'paint', visited: new Set(), lastX: 0, lastY: 0, changes: new Map(), snapshotTargets: null, movedCell: false } },
      autoPaintUndoStackRef: { current: [] },
      autoPaintRedoStackRef: { current: [] },
      setAutoPaintSelectedRectIndex: vi.fn(),
      setAutoPaintHoverHandle,
      syncAutoPaintHistoryCounts: vi.fn(),
      commitAutoPaintTargetsChange: vi.fn(),
      hitTestSelectedAutoPaintRectHandle,
      computeTransformedAutoPaintRect: vi.fn(),
      applyAutoPaintCellStrokeBatch: vi.fn(),
      finishAutoPaintCellStroke: vi.fn(),
      pickAutoPaintBrushAt: vi.fn(),
      applyAutoPaintEraseAt: vi.fn(),
      cessionEditActiveRef: { current: false },
      cessionEditDirectionRef: { current: 'give' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set() },
      cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: { current: new Set() },
      cessionRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      cessionCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Set(), movedCell: false } },
      cessionPreviewRef: { current: null },
      readRawCellsSnapshot: vi.fn(() => null),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: vi.fn(),
      multiSelectActiveRef: { current: false },
      multiSelectRunningRef: { current: false },
      multiSelectToolRef: { current: 'cell' },
      multiSelectSpacePanRef: { current: false },
      multiSelectCellsRef: { current: new Map() },
      multiSelectRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      multiSelectCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Map(), startedAt: 0, movedCell: false, lastSoundAt: 0, limitNotified: false } },
      setMultiSelectCells: vi.fn(),
      addMultiSelectCells: vi.fn(),
      removeMultiSelectCells: vi.fn(),
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => true,
      factionSpawnPickActiveRef: { current: false },
      setFactionSpawnPickActive: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
      pickColorAt: vi.fn(),
      clearHoverState: vi.fn(),
      notifyInspectListeners: vi.fn(),
      syncRendererHoverVisuals: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell: vi.fn(),
      setPinnedFactionId: vi.fn(),
      addToast: vi.fn(),
    } as unknown as UseCanvasInteractionParams);

    // 喪失 → 復旧（pointerdown を1度も挟まない）
    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current += 1;
    glContextStatusRef.current = 'ok';

    // 押下なしマウス移動だけで inspect（座標・AP見積もり）とハンドルホバーが復帰する
    interaction.handlePointerMove({
      type: 'pointermove',
      pointerId: 1,
      pointerType: 'mouse',
      button: -1,
      buttons: 0,
      clientX: 120,
      clientY: 130,
      currentTarget: null,
    } as unknown as PointerEvent);

    expect(hitTestSelectedAutoPaintRectHandle).toHaveBeenCalledWith(120, 130);
    expect(setAutoPaintHoverHandle).toHaveBeenCalled();
    expect(logicPostMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: 'inspect', x: 6, y: 7 })
    );
  });

  it('旧タッチAを押したまま復旧し新タッチBを押してからAを離してもBは通常タップになり、本物のピンチからは残り1本でパン継続する', () => {
    const origWindow = globalThis.window;
    (globalThis as unknown as { window: unknown }).window = {
      requestAnimationFrame: vi.fn(() => 1),
      cancelAnimationFrame: vi.fn(),
    };
    try {
    const postMessage = vi.fn();
    const setSelectedCell = vi.fn();
    const panBy = vi.fn();
    const zoomAt = vi.fn();
    const glContextStatusRef = { current: 'ok' as GlContextStatus };
    const glContextLossSeqRef = { current: 0 };

    const interaction = useCanvasInteraction({
      canvasRef: { current: null },
      rendererRef: {
        current: {
          screenToBoard: () => ({ x: 3, y: 4 }),
          camera: { cx: 10, cy: 10, zoom: 10 },
          panBy,
          zoomAt,
        },
      },
      buffersRef: { current: null },
      logicWorkerRef: { current: null },
      netWorkerRef: { current: { postMessage } },
      glContextStatusRef,
      glContextLossSeqRef,
      stateRef: {
        current: {
          boardWidth: 20,
          boardHeight: 20,
          boardLoaded: true,
          user: { id: 1, faction_id: 1, ap: 10, permissions: { can_recolor: true, can_declare_war: true } },
          factions: [{ id: 1 }],
          diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
          season: { phase: 'active', game_rules: { max_layers: 10 } },
          actionMode: 0,
          selectedColorId: 1,
          paintColorId: null,
          eyedropperActive: false,
          selectedCell: null,
          confirmTapMode: false,
        },
      },
      user: { id: 1, faction_id: 1, permissions: { can_declare_war: true, can_recolor: true } },
      factions: [{ id: 1 }],
      diplomacy: { wars: [], alliances: [], truces: [], campaigns: [] },
      season: { phase: 'active' },
      actionMode: 0,
      selectedColorId: 1,
      selectedCell: null,
      pinnedFactionId: 0,
      pendingWar: null,
      pendingWarRef: { current: null },
      hoverInfoRef: { current: null },
      selectedInfoRef: { current: null },
      nextInspectReqIdRef: { current: 0 },
      hoverInspectReqIdRef: { current: 0 },
      selectInspectReqIdRef: { current: 0 },
      pendingWarInspectReqIdRef: { current: 0 },
      nextActionIdRef: { current: 0 },
      wsGenRef: { current: 1 },
      sentActionQueueRef: { current: [] },
      refreshHoverFromLastMouseRef: { current: vi.fn() },
      refreshActiveInspectRef: { current: vi.fn() },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      autoPaintSavingRef: { current: false },
      autoPaintEditToolRef: { current: 'rect' },
      autoPaintSpacePanRef: { current: false },
      autoPaintDraftRef: { current: null },
      autoPaintBrushColorRef: { current: 0 },
      autoPaintCaptureColorModeRef: { current: 'current' },
      autoPaintCaptureMergeModeRef: { current: 'overwrite' },
      autoPaintCaptureSelectModeRef: { current: 'all' },
      autoPaintSelectedRectIndexRef: { current: null },
      autoPaintRectDragRef: { current: { active: false, pointerId: -1, startX: 0, startY: 0, curX: 0, curY: 0 } },
      autoPaintRectTransformRef: { current: null },
      autoPaintCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'paint', visited: new Set(), lastX: 0, lastY: 0, changes: new Map(), snapshotTargets: null, movedCell: false } },
      autoPaintUndoStackRef: { current: [] },
      autoPaintRedoStackRef: { current: [] },
      setAutoPaintSelectedRectIndex: vi.fn(),
      setAutoPaintHoverHandle: vi.fn(),
      syncAutoPaintHistoryCounts: vi.fn(),
      commitAutoPaintTargetsChange: vi.fn(),
      hitTestSelectedAutoPaintRectHandle: vi.fn(() => null),
      computeTransformedAutoPaintRect: vi.fn(),
      applyAutoPaintCellStrokeBatch: vi.fn(),
      finishAutoPaintCellStroke: vi.fn(),
      pickAutoPaintBrushAt: vi.fn(),
      applyAutoPaintEraseAt: vi.fn(),
      cessionEditActiveRef: { current: false },
      cessionEditDirectionRef: { current: 'give' },
      cessionTargetFactionIdRef: { current: 0 },
      requestAdjacentFactionIdSetRef: { current: new Set() },
      cessionEditToolRef: { current: 'rect' },
      cessionSpacePanRef: { current: false },
      cessionSelectedKeysRef: { current: new Set() },
      cessionRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      cessionCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Set(), movedCell: false } },
      cessionPreviewRef: { current: null },
      readRawCellsSnapshot: vi.fn(() => null),
      syncCessionSelectedKeys: vi.fn(),
      onAutoSelectRequestSourceFaction: vi.fn(),
      multiSelectActiveRef: { current: false },
      multiSelectRunningRef: { current: false },
      multiSelectToolRef: { current: 'cell' },
      multiSelectSpacePanRef: { current: false },
      multiSelectCellsRef: { current: new Map() },
      multiSelectRectDragRef: { current: { active: false, pointerId: -1, mode: 'add', startX: 0, startY: 0, curX: 0, curY: 0 } },
      multiSelectCellStrokeRef: { current: { active: false, pointerId: -1, mode: 'add', visited: new Set(), lastX: 0, lastY: 0, snapshotBefore: new Map(), startedAt: 0, movedCell: false, lastSoundAt: 0, limitNotified: false } },
      setMultiSelectCells: vi.fn(),
      addMultiSelectCells: vi.fn(),
      removeMultiSelectCells: vi.fn(),
      readLiveCellForBatch: () => ({ terrain: 1, factionId: 1, colorId: 1, layers: 1, adjacent: true }),
      checkLiveOverseasCoastalAccess: () => true,
      factionSpawnPickActiveRef: { current: false },
      setFactionSpawnPickActive: vi.fn(),
      setFactionSpawnCell: vi.fn(),
      readCellOwnerAndTerrain: () => ({ terrain: 1, factionId: 1, hasOldCore: false }),
      pickColorAt: vi.fn(),
      clearHoverState: vi.fn(),
      notifyInspectListeners: vi.fn(),
      syncRendererHoverVisuals: vi.fn(),
      requestOverlayRedraw: vi.fn(),
      openAuthModal: vi.fn(),
      openFactionModal: vi.fn(),
      setPendingJoinFactionId: vi.fn(),
      setPendingWar: vi.fn(),
      setSelectedCell,
      setPinnedFactionId: vi.fn(),
      addToast: vi.fn(),
    } as unknown as UseCanvasInteractionParams);

    const makeTouch = (type: string, pointerId: number, clientX: number, clientY: number) =>
      ({
        type,
        pointerId,
        pointerType: 'touch',
        button: 0,
        buttons: type === 'pointerup' ? 0 : 1,
        clientX,
        clientY,
        preventDefault: vi.fn(),
        currentTarget: {
          setPointerCapture: vi.fn(),
          hasPointerCapture: () => false,
          releasePointerCapture: vi.fn(),
        },
      }) as unknown as PointerEvent;

    // 1) 喪失前にタッチA(id=10)を押下 → 喪失→復旧
    interaction.handlePointerDown(makeTouch('pointerdown', 10, 50, 50));
    glContextStatusRef.current = 'lost';
    glContextLossSeqRef.current += 1;
    glContextStatusRef.current = 'ok';

    // 2) 復旧後に新しいタッチB(id=20)を押下してから旧タッチA(id=10)を離す → B の状態は壊されない
    interaction.handlePointerDown(makeTouch('pointerdown', 20, 100, 100));
    interaction.handlePointerUp(makeTouch('pointerup', 10, 50, 50));
    expect(setSelectedCell).not.toHaveBeenCalled();

    // 3) タッチB(id=20)を離すと通常のタッチタップ（セル選択）として処理される
    interaction.handlePointerUp(makeTouch('pointerup', 20, 100, 100));
    expect(setSelectedCell).toHaveBeenCalledTimes(1);
    expect(setSelectedCell).toHaveBeenCalledWith({ x: 3, y: 4 });

    // 4) 本物の2本指ピンチ(id=30, 31)から片方(id=31)を離すと、残り1本(id=30)でパンを継続できる
    panBy.mockClear();
    interaction.handlePointerDown(makeTouch('pointerdown', 30, 100, 100));
    interaction.handlePointerDown(makeTouch('pointerdown', 31, 200, 100));
    interaction.handlePointerUp(makeTouch('pointerup', 31, 200, 100));
    interaction.handlePointerMove(makeTouch('pointermove', 30, 125, 115));
    expect(panBy).toHaveBeenCalledWith(25, 15);
    interaction.handlePointerUp(makeTouch('pointerup', 30, 125, 115));
    // ピンチ継続ドラッグ終了時は誤タップ選択されない
    expect(setSelectedCell).toHaveBeenCalledTimes(1);
    expect(postMessage).not.toHaveBeenCalled();
    } finally {
      (globalThis as unknown as { window: unknown }).window = origWindow;
    }
  });
});

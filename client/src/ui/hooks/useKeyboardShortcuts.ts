import { level } from '../mapEffects';
import { Dispatch, StateUpdater, useEffect, useRef } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { AutoPaintEditTool } from '../../shared/autoPaint';
import { CessionEditTool } from '../../shared/cession';
import { MultiSelectPlan, MultiSelectTool } from '../../shared/multiPaint';
import {
  ActionMode,
  AutoPaintDraft,
  AutoPaintTargets,
  CessionProposalDetail,
  OverlayMode,
  UserProfile,
} from '../../shared/protocol';
import { resolveTimelapseKeyAction, stepTimelapseSpeed, type TimelapseControls } from '../../shared/timelapse';
import { PendingWarAction, resolveNextOverlayMode } from '../appHelpers';
import { PendingBatchWar } from '../useMultiSelectController';
import { resolveLiveKeyAction, resolveModalShortcutKey, ShortcutModalKind } from './keyboardShortcuts';
import { GlContextStatus, isGlContextBlocked } from './glContextGuard';
import { CessionConfirmState } from './useCessionController';
import { AppModal } from './useGameSessionActions';
import { AddToastFn, RefBox } from './useNotificationController';

export interface UseKeyboardShortcutsParams {
  rendererRef: RefBox<BoardGLRenderer | null>;
  glContextStatusRef?: RefBox<GlContextStatus>;
  reducedMotionRef: RefBox<boolean>;
  stateRef: RefBox<{
    actionMode: ActionMode;
    confirmTapMode: boolean;
    user: UserProfile | null;
  }>;
  user: UserProfile | null;
  modal: AppModal;
  pendingWar: PendingWarAction | null;
  pendingJoinFactionId: number | null;
  pendingBatchWar: PendingBatchWar | null;
  cessionConfirm: CessionConfirmState;
  mapSettingsOpen: boolean;
  mobileMenuOpen: boolean;
  paintPaletteOpen: boolean;
  eyedropperActive: boolean;
  selectedCell: { x: number; y: number } | null;
  pinnedFactionId: number;
  timelapseMode: boolean;
  timelapseShortcutsOpen: boolean;
  timelapseControls: TimelapseControls;
  notifModalBusyRef: RefBox<boolean>;
  authModalBusyRef?: RefBox<boolean>;
  autoPaintModalCloseRef: RefBox<(() => void) | null>;
  multiSelectActiveRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  multiSelectSpacePanRef: RefBox<boolean>;
  multiSelectCellsRef: RefBox<Map<number, unknown>>;
  multiSelectRectDragRef?: RefBox<unknown | null>;
  multiSelectCellStrokeRef?: RefBox<unknown | null>;
  multiSelectPlanRef: RefBox<MultiSelectPlan | null>;
  multiSelectPlanPendingRef: RefBox<boolean>;
  autoPaintEditActiveRef: RefBox<boolean>;
  autoPaintSavingRef: RefBox<boolean>;
  autoPaintEditToolRef: RefBox<AutoPaintEditTool>;
  autoPaintPrevDrawToolRef: RefBox<'rect' | 'cell' | 'capture'>;
  autoPaintSpacePanRef: RefBox<boolean>;
  autoPaintSelectedRectIndexRef: RefBox<number | null>;
  autoPaintDraftRef: RefBox<AutoPaintDraft | null>;
  cessionEditActiveRef: RefBox<boolean>;
  cessionSpacePanRef: RefBox<boolean>;
  cessionBusyRef: RefBox<boolean>;
  cessionPreviewRef: RefBox<CessionProposalDetail | null>;
  ceasefirePreviewRef?: RefBox<{ id: number | null } | null>;
  closeCeasefirePreview?: () => void;
  ceasefireModalOpen?: boolean;
  ceasefireTermsBusyRef?: RefBox<boolean>;
  closeCeasefireModal?: () => void;
  cessionSelectedKeysRef: RefBox<Set<number>>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonPreviewOpenRef?: RefBox<boolean>;
  abandonBusyRef?: RefBox<boolean>;
  factionSpawnPickActiveRef: RefBox<boolean>;
  highlightedLogAreaRef: RefBox<unknown | null>;
  selectedInfoRef: RefBox<unknown | null>;
  pendingFocusFactionRef?: RefBox<number | null>;
  refreshHoverFromLastMouseRef: RefBox<() => void>;
  setCessionConfirm: Dispatch<StateUpdater<CessionConfirmState>>;
  setPendingBatchWar: Dispatch<StateUpdater<PendingBatchWar | null>>;
  setAutoPaintEditTool: Dispatch<StateUpdater<AutoPaintEditTool>>;
  changeAutoPaintEditorTool: (tool: AutoPaintEditTool) => void;
  closeModal: () => void;
  openFactionModal: () => void;
  openModalByShortcut: (kind: ShortcutModalKind) => void;
  toggleTimelapse: () => void;
  toggleShowBorders: () => boolean;
  toggleShowCoreMarker: () => boolean;
  toggleShowFactionNames: () => boolean;
  toggleShowGrid: () => boolean;
  toggleShowMinimap: () => boolean;
  toggleSoundMuted: () => boolean;
  executeSelectedCell: (x: number, y: number) => void;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  setMapSettingsOpen: Dispatch<StateUpdater<boolean>>;
  setMobileMenuOpen: Dispatch<StateUpdater<boolean>>;
  setEyedropperActive: Dispatch<StateUpdater<boolean>>;
  setFactionSpawnPickActive: Dispatch<StateUpdater<boolean>>;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  clearHighlightedLogArea: () => void;
  setTimelapseSpeed: Dispatch<StateUpdater<number>>;
  toggleTimelapseLeaderboard: () => void;
  toggleTimelapseWarLines?: () => void;
  setTimelapseShortcutsOpen: Dispatch<StateUpdater<boolean>>;
  setShowFactionNames: Dispatch<StateUpdater<boolean>>;
  setAutoPaintSpacePan: Dispatch<StateUpdater<boolean>>;
  setAutoPaintSelectedRectIndex: Dispatch<StateUpdater<number | null>>;
  setCessionEditTool: Dispatch<StateUpdater<CessionEditTool>>;
  setCessionSpacePan: Dispatch<StateUpdater<boolean>>;
  setMultiSelectTool: (tool: MultiSelectTool) => void;
  setMultiSelectSpacePan: (active: boolean) => void;
  setOverlayMode: Dispatch<StateUpdater<OverlayMode>>;
  setPaintPaletteOpen: Dispatch<StateUpdater<boolean>>;
  setActionMode: Dispatch<StateUpdater<ActionMode>>;
  setConfirmTapMode: Dispatch<StateUpdater<boolean>>;
  clearHoverState: () => void;
  notifyInspectListeners: () => void;
  requestOverlayRedraw: () => void;
  closeTimelapse: () => void;
  focusFaction: (fid: number) => void;
  exitAutoPaintEditMode: (restoreModal: boolean) => void;
  handleAutoPaintUndo: () => void;
  handleAutoPaintRedo: () => void;
  commitAutoPaintTargetsChange: (nextTargets: AutoPaintTargets) => void;
  enterMultiSelectWithReset: () => void;
  exitMultiSelectMode: () => void;
  clearMultiSelectCells: () => void;
  removeSkippedFromMultiSelect: () => void;
  handleRequestExecuteMultiSelect: () => void;
  handleCancelMultiSelectRun: () => void;
  exitCessionMode: (restoreDiplomacy: boolean) => void;
  clearCessionSelection: () => void;
  resetCessionState: () => void;
  addToast: AddToastFn;
}

/**
 * prefers-reduced-motion 監視と盤面・各種エディタ用キーボードショートカットを管理するフック
 */
export function useKeyboardShortcuts({
  rendererRef,
  glContextStatusRef,
  reducedMotionRef,
  stateRef,
  user,
  modal,
  pendingWar,
  pendingJoinFactionId,
  pendingBatchWar,
  cessionConfirm,
  mapSettingsOpen,
  mobileMenuOpen,
  paintPaletteOpen,
  eyedropperActive,
  selectedCell,
  pinnedFactionId,
  timelapseMode,
  timelapseShortcutsOpen,
  timelapseControls,
  notifModalBusyRef,
  authModalBusyRef,
  autoPaintModalCloseRef,
  multiSelectActiveRef,
  multiSelectRunningRef,
  multiSelectSpacePanRef,
  multiSelectCellsRef,
  multiSelectRectDragRef,
  multiSelectCellStrokeRef,
  multiSelectPlanRef,
  multiSelectPlanPendingRef,
  autoPaintEditActiveRef,
  autoPaintSavingRef,
  autoPaintEditToolRef,
  autoPaintPrevDrawToolRef,
  autoPaintSpacePanRef,
  autoPaintSelectedRectIndexRef,
  autoPaintDraftRef,
  cessionEditActiveRef,
  cessionSpacePanRef,
  cessionBusyRef,
  cessionPreviewRef,
  ceasefirePreviewRef,
  closeCeasefirePreview,
  ceasefireModalOpen,
  ceasefireTermsBusyRef,
  closeCeasefireModal,
  cessionSelectedKeysRef,
  abandonEditActiveRef,
  abandonPreviewOpenRef,
  abandonBusyRef,
  factionSpawnPickActiveRef,
  highlightedLogAreaRef,
  selectedInfoRef,
  pendingFocusFactionRef,
  refreshHoverFromLastMouseRef,
  setCessionConfirm,
  setPendingBatchWar,
  setAutoPaintEditTool,
  changeAutoPaintEditorTool,
  closeModal,
  openFactionModal,
  openModalByShortcut,
  toggleTimelapse,
  toggleShowBorders,
  toggleShowCoreMarker,
  toggleShowFactionNames,
  toggleShowGrid,
  toggleShowMinimap,
  toggleSoundMuted,
  executeSelectedCell,
  setPendingWar,
  setPendingJoinFactionId,
  setMapSettingsOpen,
  setMobileMenuOpen,
  setEyedropperActive,
  setFactionSpawnPickActive,
  setSelectedCell,
  setPinnedFactionId,
  clearHighlightedLogArea,
  setTimelapseSpeed,
  toggleTimelapseLeaderboard,
  toggleTimelapseWarLines,
  setTimelapseShortcutsOpen,
  setShowFactionNames,
  setAutoPaintSpacePan,
  setAutoPaintSelectedRectIndex,
  setCessionEditTool,
  setCessionSpacePan,
  setMultiSelectTool,
  setMultiSelectSpacePan,
  setOverlayMode,
  setPaintPaletteOpen,
  setActionMode,
  setConfirmTapMode,
  clearHoverState,
  notifyInspectListeners,
  requestOverlayRedraw,
  closeTimelapse,
  focusFaction,
  exitAutoPaintEditMode,
  handleAutoPaintUndo,
  handleAutoPaintRedo,
  commitAutoPaintTargetsChange,
  enterMultiSelectWithReset,
  exitMultiSelectMode,
  clearMultiSelectCells,
  removeSkippedFromMultiSelect,
  handleRequestExecuteMultiSelect,
  handleCancelMultiSelectRun,
  exitCessionMode,
  clearCessionSelection,
  resetCessionState,
  addToast,
}: UseKeyboardShortcutsParams): void {
  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
    const apply = () => {
      reducedMotionRef.current = mq.matches;
      if (rendererRef.current) {
        rendererRef.current.reducedMotion = !level || mq.matches;
      }
      requestOverlayRedraw();
    };
    apply();
    if (typeof mq.addEventListener === 'function') {
      mq.addEventListener('change', apply);
      return () => mq.removeEventListener('change', apply);
    }
    mq.addListener?.(apply);
    return () => mq.removeListener?.(apply);
  }, [reducedMotionRef, rendererRef, requestOverlayRedraw]);

  const keyHandlersRef = useRef<{
    onKeyDown: (e: KeyboardEvent) => void;
    onKeyUp: (e: KeyboardEvent) => void;
    onWindowBlur: () => void;
  }>({
    onKeyDown: () => {},
    onKeyUp: () => {},
    onWindowBlur: () => {},
  });

  {
    const closeActiveModal = () => {
      if (modal === 'auth' && authModalBusyRef?.current) return;
      if (modal === 'notifications' && notifModalBusyRef.current) return;
      if (modal === 'autopaint' && autoPaintModalCloseRef.current) {
        autoPaintModalCloseRef.current();
      } else {
        closeModal();
      }
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.isComposing || e.keyCode === 229) return;

      if (e.key === 'Escape' && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (multiSelectRunningRef.current) {
          handleCancelMultiSelectRun();
        } else if (cessionConfirm) {
          if (!cessionBusyRef.current) {
            setCessionConfirm(null);
          }
        } else if (pendingBatchWar) {
          setPendingBatchWar(null);
        } else if (cessionEditActiveRef.current) {
          exitCessionMode(true);
        } else if (autoPaintEditActiveRef.current) {
          if (autoPaintSavingRef.current) return;
          if (autoPaintEditToolRef.current === 'eyedropper') {
            setAutoPaintEditTool(autoPaintPrevDrawToolRef.current);
          } else {
            exitAutoPaintEditMode(true);
          }
        } else if (modal) {
          closeActiveModal();
        } else if (ceasefireModalOpen && closeCeasefireModal) {
          if (!ceasefireTermsBusyRef?.current) {
            closeCeasefireModal();
          }
        } else if (cessionPreviewRef.current) {
          resetCessionState();
        } else if (ceasefirePreviewRef?.current && closeCeasefirePreview) {
          closeCeasefirePreview();
        } else if (pendingWar) {
          setPendingWar(null);
        } else if (pendingJoinFactionId !== null) {
          setPendingJoinFactionId(null);
        } else if (mapSettingsOpen) {
          setMapSettingsOpen(false);
        } else if (mobileMenuOpen) {
          setMobileMenuOpen(false);
        } else if (timelapseMode && timelapseShortcutsOpen) {
          setTimelapseShortcutsOpen(false);
        } else if (timelapseMode) {
          closeTimelapse();
        } else if (multiSelectActiveRef.current) {
          if (eyedropperActive) {
            setEyedropperActive(false);
          } else if (paintPaletteOpen) {
            setPaintPaletteOpen(false);
          } else {
            exitMultiSelectMode();
          }
        } else if (factionSpawnPickActiveRef.current) {
          factionSpawnPickActiveRef.current = false;
          setFactionSpawnPickActive(false);
          openFactionModal();
        } else if (eyedropperActive) {
          setEyedropperActive(false);
        } else if (paintPaletteOpen && stateRef.current.actionMode === 0) {
          setPaintPaletteOpen(false);
        } else if (selectedCell) {
          setSelectedCell(null);
          selectedInfoRef.current = null;
          clearHoverState();
          notifyInspectListeners();
        } else if (pinnedFactionId > 0) {
          setPinnedFactionId(0);
        } else if (highlightedLogAreaRef.current) {
          clearHighlightedLogArea();
        }
        return;
      }

      const targetEl = e.target as HTMLElement | null;
      if (isGlContextBlocked(glContextStatusRef?.current)) {
        // 描画喪失・復元失敗中は Escape キャンセルとページ再読込ボタン等のネイティブ操作だけを維持する
        return;
      }
      if (e.key === ' ' && targetEl?.closest('button, [role="button"]')) return;
      const tag = targetEl?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || targetEl?.isContentEditable) {
        return;
      }

      // 自動塗り範囲編集中の Undo / Redo（Ctrl/Cmd 修飾キー）
      if (
        autoPaintEditActiveRef.current &&
        !autoPaintSavingRef.current &&
        !timelapseMode &&
        !modal &&
        !pendingWar &&
        pendingJoinFactionId === null &&
        !pendingBatchWar &&
        !cessionConfirm &&
        (e.ctrlKey || e.metaKey) &&
        !e.altKey
      ) {
        const lower = e.key.toLowerCase();
        if (lower === 'z' && !e.shiftKey) {
          e.preventDefault();
          handleAutoPaintUndo();
          return;
        }
        if (lower === 'y' || (lower === 'z' && e.shiftKey)) {
          e.preventDefault();
          handleAutoPaintRedo();
          return;
        }
      }

      if (e.ctrlKey || e.metaKey || e.altKey) return;

      if (timelapseMode && !modal && !pendingWar && pendingJoinFactionId === null) {
        const action = resolveTimelapseKeyAction(e, { standaloneMode: false });
        if (!action) return;
        if (timelapseControls.handleKey(action)) {
          e.preventDefault();
          return;
        }
        switch (action.type) {
          case 'stepSpeed':
            e.preventDefault();
            setTimelapseSpeed((s) => stepTimelapseSpeed(s, action.delta));
            break;
          case 'toggleLeaderboard':
            e.preventDefault();
            toggleTimelapseLeaderboard();
            break;
          case 'toggleFactionNames':
            e.preventDefault();
            setShowFactionNames((v) => !v);
            break;
          case 'toggleBorders': {
            e.preventDefault();
            const next = toggleShowBorders();
            if (!mapSettingsOpen) addToast(`国境色表示: ${next ? 'ON' : 'OFF'}`, 'info');
            break;
          }
          case 'toggleWarLines':
            if (toggleTimelapseWarLines) {
              e.preventDefault();
              toggleTimelapseWarLines();
            }
            break;
          case 'toggleShortcuts':
            e.preventDefault();
            setTimelapseShortcutsOpen((v) => !v);
            break;
          case 'closeTimelapse':
            e.preventDefault();
            closeTimelapse();
            break;
          case 'fitBoard':
            rendererRef.current?.fitBoard();
            refreshHoverFromLastMouseRef.current();
            break;
          case 'zoom':
            e.preventDefault();
            rendererRef.current?.zoomAt(window.innerWidth / 2, window.innerHeight / 2, action.factor);
            refreshHoverFromLastMouseRef.current();
            break;
          case 'selectOverlayMode':
            setOverlayMode((prev) => resolveNextOverlayMode(prev, action.mode, true));
            break;
        }
      } else if (
        !timelapseMode &&
        !modal &&
        !pendingWar &&
        pendingJoinFactionId === null &&
        !pendingBatchWar &&
        !cessionConfirm
      ) {
        if (autoPaintEditActiveRef.current) {
          if (autoPaintSavingRef.current) return;
          if (e.key === ' ') {
            e.preventDefault();
            if (!autoPaintSpacePanRef.current) {
              autoPaintSpacePanRef.current = true;
              setAutoPaintSpacePan(true);
            }
            return;
          }
          if (!e.shiftKey) {
            const lower = e.key.toLowerCase();
            if (lower === 'c') {
              changeAutoPaintEditorTool('cell');
              return;
            }
            if (lower === 'r') {
              changeAutoPaintEditorTool('rect');
              return;
            }
            if (lower === 's') {
              changeAutoPaintEditorTool('capture');
              return;
            }
            if (lower === 'i') {
              setAutoPaintEditTool((prev) =>
                prev === 'eyedropper' ? autoPaintPrevDrawToolRef.current : 'eyedropper'
              );
              return;
            }
            if (lower === 'e') {
              changeAutoPaintEditorTool('erase');
              return;
            }
            if (lower === 'v') {
              changeAutoPaintEditorTool('pan');
              return;
            }
          }
          if (e.key === 'Delete' || e.key === 'Backspace') {
            const selIdx = autoPaintSelectedRectIndexRef.current;
            const curDraft = autoPaintDraftRef.current;
            if (selIdx !== null && curDraft && selIdx >= 0 && selIdx < curDraft.targets.rects.length) {
              e.preventDefault();
              const nextTargets: AutoPaintTargets = {
                ...curDraft.targets,
                rects: curDraft.targets.rects.filter((_, idx) => idx !== selIdx),
              };
              autoPaintSelectedRectIndexRef.current = null;
              setAutoPaintSelectedRectIndex(null);
              commitAutoPaintTargetsChange(nextTargets);
              return;
            }
          }
        }
        if (cessionEditActiveRef.current) {
          if (e.key === ' ') {
            e.preventDefault();
            if (!cessionSpacePanRef.current) {
              cessionSpacePanRef.current = true;
              setCessionSpacePan(true);
            }
            return;
          }
          if (!e.shiftKey) {
            const lower = e.key.toLowerCase();
            if (lower === 'k') {
              setCessionEditTool('cluster');
              return;
            }
            if (lower === 'r') {
              setCessionEditTool('rect');
              return;
            }
            if (lower === 'c') {
              setCessionEditTool('cell');
              return;
            }
            if (lower === 'e') {
              setCessionEditTool('erase');
              return;
            }
            if (lower === 'v') {
              setCessionEditTool('pan');
              return;
            }
          }
        }
        if (multiSelectActiveRef.current && !multiSelectRunningRef.current) {
          if (e.key === ' ') {
            e.preventDefault();
            if (!multiSelectSpacePanRef.current) {
              multiSelectSpacePanRef.current = true;
              setMultiSelectSpacePan(true);
            }
            return;
          }
          if (!e.shiftKey) {
            const lower = e.key.toLowerCase();
            if (lower === 'c') {
              setMultiSelectTool('cell');
              setEyedropperActive(false);
              return;
            }
            if (lower === 'k') {
              setMultiSelectTool('cluster');
              setEyedropperActive(false);
              return;
            }
            if (lower === 'r') {
              setMultiSelectTool('rect');
              setEyedropperActive(false);
              return;
            }
            if (lower === 'e') {
              setMultiSelectTool('rect-remove');
              setEyedropperActive(false);
              return;
            }
            if (lower === 'v') {
              setMultiSelectTool('pan');
              setEyedropperActive(false);
              return;
            }
          }
        }

        const hasConfirmDialog =
          pendingWar !== null ||
          pendingJoinFactionId !== null ||
          pendingBatchWar !== null ||
          cessionConfirm !== null ||
          Boolean(ceasefireModalOpen);

        const liveAction = resolveLiveKeyAction(e, {
          modal,
          hasConfirmDialog,
          isAutoPaintEdit: autoPaintEditActiveRef.current,
          isCessionEdit: cessionEditActiveRef.current,
          isCessionPreview:
            cessionPreviewRef.current !== null || Boolean(ceasefirePreviewRef?.current),
          isAbandonEdit: Boolean(abandonEditActiveRef?.current),
          isAbandonPreview: Boolean(abandonPreviewOpenRef?.current),
          isAbandonBusy: Boolean(abandonBusyRef?.current),
          isMultiSelectActive: multiSelectActiveRef.current,
          isMultiSelectRunning: multiSelectRunningRef.current,
          isFactionSpawnPick: factionSpawnPickActiveRef.current,
          hasSelectedCell: selectedCell !== null,
          confirmTapMode: stateRef.current.confirmTapMode,
        });
        if (!liveAction) return;

        switch (liveAction.type) {
          case 'toggleModal':
            e.preventDefault();
            openModalByShortcut(liveAction.modal);
            break;
          case 'toggleMapOption': {
            e.preventDefault();
            if (liveAction.option === 'borders') {
              const next = toggleShowBorders();
              if (!mapSettingsOpen) addToast(`国境色表示: ${next ? 'ON' : 'OFF'}`, 'info');
            } else if (liveAction.option === 'factionNames') {
              const next = toggleShowFactionNames();
              if (!mapSettingsOpen) addToast(`勢力名表示: ${next ? 'ON' : 'OFF'}`, 'info');
            } else if (liveAction.option === 'grid') {
              const next = toggleShowGrid();
              if (!mapSettingsOpen) addToast(`グリッド線表示: ${next ? 'ON' : 'OFF'}`, 'info');
            } else if (liveAction.option === 'coreMarker') {
              const next = toggleShowCoreMarker();
              if (!mapSettingsOpen) addToast(`中核マスの印: ${next ? 'ON' : 'OFF'}`, 'info');
            } else if (liveAction.option === 'minimap') {
              const next = toggleShowMinimap();
              if (!mapSettingsOpen) addToast(`ミニマップ表示: ${next ? 'ON' : 'OFF'}`, 'info');
            } else if (liveAction.option === 'soundMuted') {
              const nextMuted = toggleSoundMuted();
              if (!mapSettingsOpen) addToast(`効果音: ${nextMuted ? 'OFF' : 'ON'}`, 'info');
            }
            break;
          }
          case 'toggleTimelapse':
            e.preventDefault();
            toggleTimelapse();
            break;
          case 'selectOverlayMode':
            // 外交モード(5)は勢力参加中ユーザーのみ切替を許可する
            if (liveAction.mode === 5 && !stateRef.current.user?.faction_id) {
              break;
            }
            setOverlayMode(liveAction.mode);
            break;
          case 'toggleMultiSelect':
            if (multiSelectActiveRef.current) {
              exitMultiSelectMode();
            } else {
              enterMultiSelectWithReset();
            }
            break;
          case 'toggleActionMode': {
            const next = stateRef.current.actionMode === 0 ? 1 : 0;
            setPaintPaletteOpen(false);
            setActionMode(next);
            if (next === 0 && !stateRef.current.user?.permissions.can_recolor) {
              setEyedropperActive(false);
            }
            break;
          }
          case 'toggleEyedropper': {
            const curSt = stateRef.current;
            if (curSt.actionMode === 2) {
              return;
            }
            if (curSt.actionMode === 0 && !curSt.user?.permissions.can_recolor) {
              addToast('所属勢力でマス色変更権限がないため塗る色を指定できません', 'info');
            } else {
              setEyedropperActive((prev) => !prev);
            }
            break;
          }
          case 'toggleConfirmTapMode': {
            const next = !stateRef.current.confirmTapMode;
            setConfirmTapMode(next);
            if (!next) {
              setSelectedCell(null);
              selectedInfoRef.current = null;
              notifyInspectListeners();
            }
            break;
          }
          case 'togglePaintPalette': {
            const curSt = stateRef.current;
            if (curSt.actionMode === 2) {
              return;
            }
            if (curSt.actionMode !== 0) {
              if (multiSelectActiveRef.current) {
                setPaintPaletteOpen((prev) => !prev);
              }
              return;
            }
            if (!curSt.user?.permissions.can_recolor) {
              addToast('所属勢力でマス色変更権限がないため塗る色を指定できません', 'info');
            } else {
              setPaintPaletteOpen((prev) => !prev);
            }
            break;
          }
          case 'clearMultiSelect': {
            const count = multiSelectCellsRef.current.size;
            const hasActiveGesture =
              Boolean(multiSelectRectDragRef?.current) ||
              Boolean(multiSelectCellStrokeRef?.current);
            if (count > 0 || hasActiveGesture) {
              e.preventDefault();
              clearMultiSelectCells();
              if (count > 0) {
                addToast(`選択をクリアしました（${count}マス）`, 'info');
              }
            }
            break;
          }
          case 'removeSkippedMultiSelect': {
            const skippedCount = multiSelectPlanRef.current?.skipped.length ?? 0;
            if (
              stateRef.current.actionMode === 0 &&
              !multiSelectPlanPendingRef.current &&
              skippedCount > 0
            ) {
              e.preventDefault();
              removeSkippedFromMultiSelect();
            }
            break;
          }
          case 'executeMultiSelect': {
            if (
              !e.repeat &&
              multiSelectCellsRef.current.size > 0 &&
              !multiSelectPlanPendingRef.current &&
              !targetEl?.closest('button, a, [role="button"]')
            ) {
              e.preventDefault();
              handleRequestExecuteMultiSelect();
            }
            break;
          }
          case 'clearCessionSelection': {
            const count = cessionSelectedKeysRef.current.size;
            if (!cessionBusyRef.current && count > 0) {
              e.preventDefault();
              clearCessionSelection();
              addToast(`割譲範囲の選択をクリアしました（${count}マス）`, 'info');
            }
            break;
          }
          case 'executeSelectedCell':
            if (!e.repeat && selectedCell && !targetEl?.closest('button, a, [role="button"]')) {
              e.preventDefault();
              executeSelectedCell(selectedCell.x, selectedCell.y);
            }
            break;
          case 'focusMyFaction':
            if (user && user.faction_id > 0) {
              focusFaction(user.faction_id);
            }
            break;
          case 'fitBoard':
            if (pendingFocusFactionRef) pendingFocusFactionRef.current = null;
            rendererRef.current?.fitBoard();
            refreshHoverFromLastMouseRef.current();
            break;
          case 'pan':
            e.preventDefault();
            if (pendingFocusFactionRef) pendingFocusFactionRef.current = null;
            rendererRef.current?.panBy(liveAction.dx, liveAction.dy);
            refreshHoverFromLastMouseRef.current();
            break;
          case 'zoom':
            e.preventDefault();
            if (pendingFocusFactionRef) pendingFocusFactionRef.current = null;
            rendererRef.current?.zoomAt(window.innerWidth / 2, window.innerHeight / 2, liveAction.factor);
            refreshHoverFromLastMouseRef.current();
            break;
        }
      } else if (modal !== null) {
        const hasConfirmDialog =
          pendingWar !== null ||
          pendingJoinFactionId !== null ||
          pendingBatchWar !== null ||
          cessionConfirm !== null;
        if (!hasConfirmDialog && resolveModalShortcutKey(e) === modal) {
          e.preventDefault();
          closeActiveModal();
        }
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === ' ' && autoPaintSpacePanRef.current) {
        autoPaintSpacePanRef.current = false;
        setAutoPaintSpacePan(false);
      }
      if (e.key === ' ' && cessionSpacePanRef.current) {
        cessionSpacePanRef.current = false;
        setCessionSpacePan(false);
      }
      if (e.key === ' ' && multiSelectSpacePanRef.current) {
        multiSelectSpacePanRef.current = false;
        setMultiSelectSpacePan(false);
      }
    };
    const onWindowBlur = () => {
      if (autoPaintSpacePanRef.current) {
        autoPaintSpacePanRef.current = false;
        setAutoPaintSpacePan(false);
      }
      if (cessionSpacePanRef.current) {
        cessionSpacePanRef.current = false;
        setCessionSpacePan(false);
      }
      if (multiSelectSpacePanRef.current) {
        multiSelectSpacePanRef.current = false;
        setMultiSelectSpacePan(false);
      }
    };
    keyHandlersRef.current = { onKeyDown, onKeyUp, onWindowBlur };
  }

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => keyHandlersRef.current.onKeyDown(e);
    const handleKeyUp = (e: KeyboardEvent) => keyHandlersRef.current.onKeyUp(e);
    const handleWindowBlur = () => keyHandlersRef.current.onWindowBlur();
    window.addEventListener('keydown', handleKeyDown);
    window.addEventListener('keyup', handleKeyUp);
    window.addEventListener('blur', handleWindowBlur);
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      window.removeEventListener('keyup', handleKeyUp);
      window.removeEventListener('blur', handleWindowBlur);
    };
  }, []);
}

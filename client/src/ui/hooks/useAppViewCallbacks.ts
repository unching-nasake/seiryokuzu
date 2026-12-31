import { Dispatch, StateUpdater, useCallback, useEffect } from 'preact/hooks';
import { BoardGLRenderer } from '../../renderer/glRenderer';
import { formatAutoPaintApSummary } from '../../shared/autoPaint';
import { AutoPaintDraft, FactionSummary, HoverInfo, UserProfile } from '../../shared/protocol';
import { playSelectSound, setSoundMuted } from '../../shared/sound';
import { PendingWarAction } from '../appHelpers';
import { PendingBatchWar } from '../useMultiSelectController';
import { ShortcutModalKind } from './keyboardShortcuts';
import { CessionConfirmState } from './useCessionController';
import { AppModal } from './useGameSessionActions';
import { RefBox } from './useNotificationController';

export interface UseAppViewCallbacksParams {
  user: UserProfile | null;
  factionMap: Map<number, FactionSummary>;
  isTouchUi: boolean;
  autoPaintDraft: AutoPaintDraft | null;
  pendingWar: PendingWarAction | null;
  pendingBatchWar: PendingBatchWar | null;
  cessionConfirm: CessionConfirmState;
  pendingJoinFactionId: number | null;
  timelapseMode: boolean;
  showBorders: boolean;
  showCoreMarker: boolean;
  showFactionNames: boolean;
  showGrid: boolean;
  showMinimap: boolean;
  soundMuted: boolean;
  rendererRef: RefBox<BoardGLRenderer | null>;
  stateRef: RefBox<{ user: UserProfile | null }>;
  modalRef: RefBox<AppModal>;
  notifModalBusyRef: RefBox<boolean>;
  multiSelectRunningRef: RefBox<boolean>;
  abandonEditActiveRef?: RefBox<boolean>;
  abandonPreviewOpenRef?: RefBox<boolean>;
  abandonBusyRef?: RefBox<boolean>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  fetchServerNotificationsRef: RefBox<(opts?: { force?: boolean }) => Promise<void>>;
  onBrowserNotifClickRef: RefBox<() => void>;
  setShowBorders: Dispatch<StateUpdater<boolean>>;
  setShowCoreMarker: Dispatch<StateUpdater<boolean>>;
  setShowFactionNames: Dispatch<StateUpdater<boolean>>;
  setShowGrid: Dispatch<StateUpdater<boolean>>;
  setSoundMutedState: Dispatch<StateUpdater<boolean>>;
  setMobileMenuOpen: Dispatch<StateUpdater<boolean>>;
  setTimelapseShortcutsOpen: Dispatch<StateUpdater<boolean>>;
  setPaintPaletteOpen: Dispatch<StateUpdater<boolean>>;
  handleToggleShowMinimap: (checked: boolean) => void;
  refreshHoverFromLastMouse: () => void;
  syncBrowserNotifPermission: () => void;
  closeActiveBrowserNotifs: (opts?: { includeTest?: boolean }) => void;
  openModalSafely: (next: Exclude<AppModal, null>) => void;
  refreshMetadata: (force?: boolean) => Promise<void>;
  openTimelapse: () => Promise<void>;
  closeTimelapse: () => void;
  executeActionAt: (x: number, y: number, info: HoverInfo | null) => void;
  syncCessionSelectedKeys: (next: Set<number>) => void;
}

/** App.tsx の表示トグル・モーダル開閉・ズーム・自動塗りツールチップ派生値・ブラウザ通知クリックを集約するフック */
export function useAppViewCallbacks({
  user,
  factionMap,
  isTouchUi,
  autoPaintDraft,
  pendingWar,
  pendingBatchWar,
  cessionConfirm,
  pendingJoinFactionId,
  timelapseMode,
  showBorders,
  showCoreMarker,
  showFactionNames,
  showGrid,
  showMinimap,
  soundMuted,
  rendererRef,
  stateRef,
  modalRef,
  notifModalBusyRef,
  multiSelectRunningRef,
  abandonEditActiveRef,
  abandonPreviewOpenRef,
  abandonBusyRef,
  selectedInfoRef,
  fetchServerNotificationsRef,
  onBrowserNotifClickRef,
  setShowBorders,
  setShowCoreMarker,
  setShowFactionNames,
  setShowGrid,
  setSoundMutedState,
  setMobileMenuOpen,
  setTimelapseShortcutsOpen,
  setPaintPaletteOpen,
  handleToggleShowMinimap,
  refreshHoverFromLastMouse,
  syncBrowserNotifPermission,
  closeActiveBrowserNotifs,
  openModalSafely,
  refreshMetadata,
  openTimelapse,
  closeTimelapse,
  executeActionAt,
  syncCessionSelectedKeys,
}: UseAppViewCallbacksParams) {
  const isAutoPaintRunning = Boolean(
    user &&
      user.faction_id > 0 &&
      user.faction_allow_auto_paint !== false &&
      user.auto_paint_enabled
  );
  const hasAutoPaintDraft = autoPaintDraft !== null;
  const autoPaintStrategyLabel =
    user?.auto_paint_mode === 'targeted'
      ? ''
      : user?.auto_paint_strategy === 'invade'
        ? ' / 侵攻'
        : user?.auto_paint_strategy === 'defend'
          ? ' / 防衛'
          : '';
  const autoPaintApLabel =
    formatAutoPaintApSummary(user?.auto_paint_reserve_ap);
  const autoPaintStatus = isAutoPaintRunning
    ? `自動塗り稼働中（${user?.auto_paint_mode === 'targeted' ? '範囲' : '通常'}${autoPaintStrategyLabel} / ${autoPaintApLabel}）— ${isTouchUi ? 'タップ' : 'クリック'}して設定変更`
    : user && user.faction_id > 0 && user.faction_allow_auto_paint === false
      ? '自動塗り設定を開きます（現在、勢力方針により無効化されています）'
      : 'Tickごとの自動塗り設定・範囲指定を開きます';
  const autoPaintButtonTitle = hasAutoPaintDraft
    ? `${autoPaintStatus}（未保存の下書きあり）`
    : autoPaintStatus;

  const zoomInCenter = useCallback(() => {
    rendererRef.current?.zoomAt(window.innerWidth / 2, window.innerHeight / 2, 1.5);
    refreshHoverFromLastMouse();
  }, [refreshHoverFromLastMouse, rendererRef]);

  const zoomOutCenter = useCallback(() => {
    rendererRef.current?.zoomAt(window.innerWidth / 2, window.innerHeight / 2, 1 / 1.5);
    refreshHoverFromLastMouse();
  }, [refreshHoverFromLastMouse, rendererRef]);

  const hasConfirmModal =
    pendingWar !== null ||
    pendingBatchWar !== null ||
    cessionConfirm !== null ||
    (pendingJoinFactionId !== null &&
      Boolean(user && user.faction_id <= 0 && factionMap.has(pendingJoinFactionId)));

  const showNotificationList = useCallback((force: boolean) => {
    syncBrowserNotifPermission();
    closeActiveBrowserNotifs();
    openModalSafely('notifications');
    setMobileMenuOpen(false);
    void refreshMetadata();
    if (stateRef.current.user !== null) {
      void fetchServerNotificationsRef.current({ force });
    }
  }, [
    closeActiveBrowserNotifs,
    fetchServerNotificationsRef,
    openModalSafely,
    refreshMetadata,
    setMobileMenuOpen,
    stateRef,
    syncBrowserNotifPermission,
  ]);

  const openNotificationsModal = useCallback(() => showNotificationList(false), [showNotificationList]);

  const openModalByShortcut = useCallback(
    (kind: ShortcutModalKind) => {
      if (kind === 'notifications') {
        openNotificationsModal();
        return;
      }
      if (kind === 'autopaint' && multiSelectRunningRef.current) return;
      openModalSafely(kind);
      setMobileMenuOpen(false);
    },
    [multiSelectRunningRef, openModalSafely, openNotificationsModal, setMobileMenuOpen]
  );

  const toggleTimelapse = useCallback(() => {
    if (timelapseMode) {
      closeTimelapse();
    } else {
      void openTimelapse();
    }
  }, [closeTimelapse, openTimelapse, timelapseMode]);

  const toggleShowBorders = useCallback(() => {
    const next = !showBorders;
    setShowBorders(next);
    return next;
  }, [setShowBorders, showBorders]);

  const toggleShowCoreMarker = useCallback(() => {
    const next = !showCoreMarker;
    setShowCoreMarker(next);
    return next;
  }, [setShowCoreMarker, showCoreMarker]);

  const toggleShowFactionNames = useCallback(() => {
    const next = !showFactionNames;
    setShowFactionNames(next);
    return next;
  }, [setShowFactionNames, showFactionNames]);

  const toggleShowGrid = useCallback(() => {
    const next = !showGrid;
    setShowGrid(next);
    return next;
  }, [setShowGrid, showGrid]);

  const toggleShowMinimap = useCallback(() => {
    const next = !showMinimap;
    handleToggleShowMinimap(next);
    return next;
  }, [handleToggleShowMinimap, showMinimap]);

  const toggleSoundMuted = useCallback(() => {
    const next = !soundMuted;
    setSoundMuted(next);
    setSoundMutedState(next);
    if (!next) playSelectSound();
    return next;
  }, [setSoundMutedState, soundMuted]);

  const executeSelectedCellByShortcut = useCallback(
    (x: number, y: number) => {
      if (
        abandonEditActiveRef?.current ||
        abandonPreviewOpenRef?.current ||
        abandonBusyRef?.current
      ) {
        return;
      }
      executeActionAt(x, y, selectedInfoRef.current);
    },
    [abandonBusyRef, abandonEditActiveRef, abandonPreviewOpenRef, executeActionAt, selectedInfoRef]
  );

  useEffect(() => {
    if (!timelapseMode) {
      setTimelapseShortcutsOpen(false);
    }
  }, [setTimelapseShortcutsOpen, timelapseMode]);

  const clearCessionSelection = useCallback(() => {
    syncCessionSelectedKeys(new Set());
  }, [syncCessionSelectedKeys]);

  const togglePaintPalette = useCallback(() => {
    setPaintPaletteOpen((prev) => !prev);
  }, [setPaintPaletteOpen]);

  const closePaintPalette = useCallback(() => {
    setPaintPaletteOpen(false);
  }, [setPaintPaletteOpen]);

  onBrowserNotifClickRef.current = () => {
    // Push の新着が直前の取得結果や進行中の一覧に含まれない場合も再取得する。
    if (modalRef.current === null && !hasConfirmModal) {
      showNotificationList(true);
    } else if (modalRef.current === 'notifications' && !notifModalBusyRef.current) {
      closeActiveBrowserNotifs();
      void refreshMetadata();
      if (stateRef.current.user !== null) {
        void fetchServerNotificationsRef.current({ force: true });
      }
    }
  };

  return {
    isAutoPaintRunning,
    hasAutoPaintDraft,
    autoPaintButtonTitle,
    zoomInCenter,
    zoomOutCenter,
    hasConfirmModal,
    openNotificationsModal,
    openModalByShortcut,
    toggleTimelapse,
    toggleShowBorders,
    toggleShowCoreMarker,
    toggleShowFactionNames,
    toggleShowGrid,
    toggleShowMinimap,
    toggleSoundMuted,
    executeSelectedCellByShortcut,
    clearCessionSelection,
    togglePaintPalette,
    closePaintPalette,
  };
}

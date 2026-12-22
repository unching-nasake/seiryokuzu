import { useCallback, useEffect, useRef } from 'preact/hooks';
import { api } from '../../shared/api';
import { AUTH_LOGOUT_SYNC_KEY } from '../../shared/notifications';
import {
  FactionSummary,
  HoverInfo,
  SeasonPhase,
  UserProfile,
} from '../../shared/protocol';
import { releaseAudio, subscribeSoundMuted, unlockAudio } from '../../shared/sound';
import { PendingWarAction, saveBoolPref } from '../appHelpers';
import { HighlightedLogArea } from '../TopBannerStack';
import { AddToastFn, RefBox } from './useNotificationController';
import type { WsAuthIdentity } from './gameWorkers/types';
import { SentBatchActionQueueItem } from '../useMultiSelectController';

export type AppModal =
  | null
  | 'auth'
  | 'faction'
  | 'autopaint'
  | 'diplomacy'
  | 'ranking'
  | 'logs'
  | 'notifications'
  | 'help'
  | 'online';

export interface UseGameSessionActionsParams {
  user: UserProfile | null;
  seasonPhase: SeasonPhase;
  factionMap: Map<number, FactionSummary>;
  timelapseMode: boolean;
  pinnedFactionId: number;
  pendingJoinFactionId: number | null;
  pendingWar: PendingWarAction | null;
  factionSpawnPickActive: boolean;
  factionSpawnCell: { x: number; y: number } | null;
  factionCreateDraft: { name: string; colorId: number } | null;
  confirmTapMode: boolean;
  recentColors: number[];
  mobileMenuOpen: boolean;
  mapSettingsOpen: boolean;
  modal?: AppModal;
  modalRef: RefBox<AppModal>;
  headerRef: RefBox<HTMLElement | null>;
  mapMenuRef: RefBox<HTMLDivElement | null>;
  unmountedRef: RefBox<boolean>;
  logoutBusyRef: RefBox<boolean>;
  pendingLogoutIdRef: RefBox<string | null>;
  authGenRef: RefBox<number>;
  apVersionRef: RefBox<number>;
  autoPaintVersionRef: RefBox<number>;
  userInitializedRef: RefBox<boolean>;
  pendingUserEventsRef: RefBox<Array<{ event: unknown; wsGen?: number; queuedAtMs: number }>>;
  selectedInfoRef: RefBox<HoverInfo | null>;
  sentActionQueueRef: RefBox<SentBatchActionQueueItem[]>;
  nextInspectReqIdRef: RefBox<number>;
  hoverInspectReqIdRef: RefBox<number>;
  selectInspectReqIdRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  wsAuthIdentityRef?: RefBox<WsAuthIdentity | null>;
  netWorkerRef: RefBox<Worker | null>;
  autoPaintEditActiveRef: RefBox<boolean>;
  cessionEditActiveRef: RefBox<boolean>;
  cessionPreviewRef: RefBox<unknown | null>;
  factionSpawnPickActiveRef: RefBox<boolean>;
  highlightedLogAreaRef: RefBox<HighlightedLogArea | null>;
  resetCessionStateRef: RefBox<() => void>;
  rejectAllBatchWaitersRef: RefBox<(reason: string) => void>;
  exitMultiSelectModeRef: RefBox<() => void>;
  fetchServerNotificationsRef: RefBox<(opts?: { force?: boolean }) => Promise<void>>;
  stateRef: RefBox<{ user: UserProfile | null }>;
  setSoundMutedState: (v: boolean) => void;
  setHighlightedLogArea: (v: HighlightedLogArea | null) => void;
  setPendingJoinFactionId: (v: number | null) => void;
  setPendingWar: (v: PendingWarAction | null) => void;
  setModal: (v: AppModal) => void;
  setLogoutBusy: (v: boolean) => void;
  setLogoutUnconfirmed: (v: boolean) => void;
  setMobileMenuOpen: (v: boolean) => void;
  setMapSettingsOpen: (v: boolean) => void;
  setFactionSpawnPickActive: (v: boolean) => void;
  setFactionSpawnCell: (v: { x: number; y: number } | null) => void;
  setFactionCreateDraft: (v: { name: string; colorId: number } | null) => void;
  setUser: (v: UserProfile | null) => void;
  setSelectedCell: (v: { x: number; y: number } | null) => void;
  setPinnedFactionId: (v: number) => void;
  exitAutoPaintEditMode: (restoreModal: boolean) => void;
  onBeforeOpenModal?: () => void;
  resetAutoPaintEditSession: () => void;
  resetCessionState: (opts?: { notifyCeasefireCancel?: boolean }) => void;
  resetPrivateStateOnAuthLoss: () => void;
  cancelPendingMetadataRefresh: () => void;
  clearPrivateDiplomacy: () => void;
  clearUserInitRetry: () => void;
  clearToasts: () => void;
  resetNotifOnAuthSuccess: () => void;
  clearHoverState: () => void;
  notifyInspectListeners: () => void;
  resetWsDisconnectState: () => void;
  preparePushLogout: (logoutId: string, retry: boolean) => Promise<string[]>;
  buildWsUrl: () => string;
  refreshMetadata: (force?: boolean) => Promise<void>;
  addToast: AddToastFn;
}

/** 要素が DOM に接続され、画面上で可視状態かを判定する */
function isElementVisible(el: HTMLElement): boolean {
  if (!el.isConnected) return false;
  const style = window.getComputedStyle(el);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return el.getClientRects().length > 0;
}

/** モーダル閉鎖後、起点が非表示なら見えているスマホメニューボタンへフォーカスを戻す */
export function restoreModalOpenerFocus(
  opener: HTMLElement | null,
  openedFromMobileMenu: boolean,
  header: HTMLElement | null
): void {
  const openerVisible = opener !== null && isElementVisible(opener);
  if (openerVisible && opener !== document.body && opener !== document.documentElement) {
    if (document.activeElement !== opener) {
      opener.focus({ preventScroll: true });
    }
    return;
  }
  if (!openedFromMobileMenu && openerVisible) return;
  if (openedFromMobileMenu || (opener !== null && !openerVisible)) {
    const menuBtn = header?.querySelector<HTMLButtonElement>(
      '.mobile-quick-bar button[aria-expanded]'
    );
    if (menuBtn && isElementVisible(menuBtn)) {
      menuBtn.focus({ preventScroll: true });
    }
  }
}

/** セッション切替・ログアウト・モーダル遷移安全性・各種 UI 状態のガード/永続化効果を集約するフック */
export function useGameSessionActions({
  user,
  onBeforeOpenModal,
  seasonPhase,
  factionMap,
  timelapseMode,
  pinnedFactionId,
  pendingJoinFactionId,
  pendingWar,
  factionSpawnPickActive,
  factionSpawnCell,
  factionCreateDraft,
  confirmTapMode,
  recentColors,
  mobileMenuOpen,
  mapSettingsOpen,
  modal = null,
  modalRef,
  headerRef,
  mapMenuRef,
  unmountedRef,
  logoutBusyRef,
  pendingLogoutIdRef,
  authGenRef,
  apVersionRef,
  autoPaintVersionRef,
  userInitializedRef,
  pendingUserEventsRef,
  selectedInfoRef,
  sentActionQueueRef,
  nextInspectReqIdRef,
  hoverInspectReqIdRef,
  selectInspectReqIdRef,
  wsGenRef,
  wsAuthIdentityRef,
  netWorkerRef,
  autoPaintEditActiveRef,
  cessionEditActiveRef,
  cessionPreviewRef,
  factionSpawnPickActiveRef,
  highlightedLogAreaRef,
  resetCessionStateRef,
  rejectAllBatchWaitersRef,
  exitMultiSelectModeRef,
  fetchServerNotificationsRef,
  stateRef,
  setSoundMutedState,
  setHighlightedLogArea,
  setPendingJoinFactionId,
  setPendingWar,
  setModal,
  setLogoutBusy,
  setLogoutUnconfirmed,
  setMobileMenuOpen,
  setMapSettingsOpen,
  setFactionSpawnPickActive,
  setFactionSpawnCell,
  setFactionCreateDraft,
  setUser,
  setSelectedCell,
  setPinnedFactionId,
  exitAutoPaintEditMode,
  resetAutoPaintEditSession,
  resetCessionState,
  resetPrivateStateOnAuthLoss,
  cancelPendingMetadataRefresh,
  clearPrivateDiplomacy,
  clearUserInitRetry,
  clearToasts,
  resetNotifOnAuthSuccess,
  clearHoverState,
  notifyInspectListeners,
  resetWsDisconnectState,
  preparePushLogout,
  buildWsUrl,
  refreshMetadata,
  addToast,
}: UseGameSessionActionsParams) {
  useEffect(() => {
    const onUnlock = () => unlockAudio();
    window.addEventListener('pointerdown', onUnlock, { capture: true, passive: true });
    window.addEventListener('keydown', onUnlock, { capture: true, passive: true });
    const unsubMuted = subscribeSoundMuted(setSoundMutedState);
    return () => {
      window.removeEventListener('pointerdown', onUnlock, true);
      window.removeEventListener('keydown', onUnlock, true);
      unsubMuted();
      releaseAudio();
    };
  }, [setSoundMutedState]);

  useEffect(() => {
    if (pinnedFactionId > 0 && highlightedLogAreaRef.current) {
      setHighlightedLogArea(null);
    }
  }, [highlightedLogAreaRef, pinnedFactionId, setHighlightedLogArea]);

  useEffect(() => {
    if (
      pendingJoinFactionId !== null &&
      (seasonPhase !== 'active' ||
        !user ||
        user.faction_id > 0 ||
        !factionMap.has(pendingJoinFactionId))
    ) {
      setPendingJoinFactionId(null);
    }
  }, [pendingJoinFactionId, seasonPhase, user, factionMap, setPendingJoinFactionId]);

  useEffect(() => {
    if (
      pendingWar !== null &&
      (!user || user.faction_id <= 0 || !factionMap.has(pendingWar.targetFactionId))
    ) {
      setPendingWar(null);
    }
  }, [pendingWar, user, factionMap, setPendingWar]);

  useEffect(() => {
    if (user && user.faction_id <= 0 && seasonPhase === 'active' && !timelapseMode) return;
    if (factionSpawnPickActive) {
      factionSpawnPickActiveRef.current = false;
      setFactionSpawnPickActive(false);
    }
    if (factionSpawnCell !== null) {
      setFactionSpawnCell(null);
    }
    if (factionCreateDraft !== null) {
      setFactionCreateDraft(null);
    }
  }, [
    user,
    seasonPhase,
    timelapseMode,
    factionSpawnPickActive,
    factionSpawnCell,
    factionCreateDraft,
    factionSpawnPickActiveRef,
    setFactionSpawnPickActive,
    setFactionSpawnCell,
    setFactionCreateDraft,
  ]);

  useEffect(() => {
    saveBoolPref('seiryokuzu_confirm_tap_mode', confirmTapMode);
  }, [confirmTapMode]);

  useEffect(() => {
    try {
      localStorage.setItem('seiryokuzu_recent_colors', JSON.stringify(recentColors));
    } catch {
      // ignore
    }
  }, [recentColors]);

  // ヘッダーの実測高さに応じて下部HUD（バナー・ミニマップ・トースト等）の上端オフセットを動的調整
  useEffect(() => {
    const updateHudTopOffset = () => {
      const el = headerRef.current;
      if (!el) return;
      if (window.innerWidth <= 768 && mobileMenuOpen) return;
      const rect = el.getBoundingClientRect();
      const offset = Math.ceil(rect.bottom + 8);
      document.documentElement.style.setProperty('--hud-top-offset', `${offset}px`);
    };

    updateHudTopOffset();
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(updateHudTopOffset) : null;
    if (ro && headerRef.current) ro.observe(headerRef.current);
    window.addEventListener('resize', updateHudTopOffset);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', updateHudTopOffset);
    };
  }, [headerRef, mobileMenuOpen]);

  useEffect(() => {
    if (!mapSettingsOpen) return;
    // pointerdown で閉じるとモバイルメニュー内のレイアウトが先に縮んで他ボタンの1回目タップが無効化されるため click で判定する
    const onClick = (e: MouseEvent) => {
      if (mapMenuRef.current && !mapMenuRef.current.contains(e.target as Node)) {
        setMapSettingsOpen(false);
      }
    };
    window.addEventListener('click', onClick);
    return () => window.removeEventListener('click', onClick);
  }, [mapMenuRef, mapSettingsOpen, setMapSettingsOpen]);

  const modalOpenerRef = useRef<HTMLElement | null>(null);
  const openedFromMobileMenuRef = useRef(false);
  const prevModalRef = useRef<AppModal>(modal);

  useEffect(() => {
    const prevModal = prevModalRef.current;
    prevModalRef.current = modal;
    if (prevModal !== null && modal === null) {
      const opener = modalOpenerRef.current;
      const fromMobileMenu = openedFromMobileMenuRef.current;
      modalOpenerRef.current = null;
      openedFromMobileMenuRef.current = false;
      restoreModalOpenerFocus(opener, fromMobileMenu, headerRef.current);
    }
  }, [headerRef, modal]);

  const openModalSafely = useCallback(
    (nextModal: NonNullable<AppModal>) => {
      if (modalRef?.current === null) {
        modalOpenerRef.current =
          typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
            ? document.activeElement
            : null;
        openedFromMobileMenuRef.current = Boolean(mobileMenuOpen);
      }
      if (autoPaintEditActiveRef.current) {
        exitAutoPaintEditMode(false);
      }
      if (cessionEditActiveRef.current || cessionPreviewRef.current !== null) {
        resetCessionState({ notifyCeasefireCancel: true });
      }
      onBeforeOpenModal?.();
      setModal(nextModal);
    },
    [
      autoPaintEditActiveRef,
      cessionEditActiveRef,
      cessionPreviewRef,
      exitAutoPaintEditMode,
      mobileMenuOpen,
      modalRef,
      onBeforeOpenModal,
      resetCessionState,
      setModal,
    ]
  );

  const handleLogout = useCallback(async () => {
    if (logoutBusyRef.current) return;
    const retry = pendingLogoutIdRef.current !== null;
    const logoutId = pendingLogoutIdRef.current ?? stateRef.current.user?.logout_id;
    if (!logoutId) {
      addToast('セッションを確認できません。ページを再読み込みしてください。', 'error');
      return;
    }
    pendingLogoutIdRef.current = logoutId;
    logoutBusyRef.current = true;
    setLogoutBusy(true);
    // DB 削除失敗でも session_revoked が届くため、再試行の可否は user と分けて管理する。
    setLogoutUnconfirmed(true);
    try {
      const current = stateRef.current.user;
      const endpoints = !current || current.logout_id === logoutId
        ? await preparePushLogout(logoutId, retry)
        : [];
      const result = await api.logout(logoutId, endpoints).catch(() => null);
      if (pendingLogoutIdRef.current !== logoutId) return;
      if (result?.session_changed || (stateRef.current.user && stateRef.current.user.logout_id !== logoutId)) {
        pendingLogoutIdRef.current = null;
        setLogoutUnconfirmed(false);
        if (stateRef.current.user?.logout_id === logoutId) {
          resetPrivateStateOnAuthLoss();
          void refreshMetadata(true);
        }
        addToast('セッションが切り替わったため、ログアウトを中止しました。', 'info');
        return;
      }
      if (result?.ok !== true) {
        addToast('ログアウトが完了していません。もう一度ログアウトしてください。', 'error');
        return;
      }
      pendingLogoutIdRef.current = null;
      setLogoutUnconfirmed(false);
      try {
        window.localStorage.setItem(AUTH_LOGOUT_SYNC_KEY, `${Date.now()}|${logoutId}`);
      } catch {
        // ストレージアクセス不可環境では単一タブのみログアウト処理する
      }
      if (autoPaintEditActiveRef.current) {
        exitAutoPaintEditMode(false);
      }
      if (cessionEditActiveRef.current || cessionPreviewRef.current !== null) {
        resetCessionState();
      }
      if (
        modalRef.current === 'faction' ||
        modalRef.current === 'autopaint' ||
        modalRef.current === 'diplomacy' ||
        modalRef.current === 'notifications'
      ) {
        setModal(null);
      }
      setMobileMenuOpen(false);
      resetPrivateStateOnAuthLoss();
      addToast('ログアウトしました', 'info');
    } finally {
      logoutBusyRef.current = false;
      if (!unmountedRef.current) {
        setLogoutBusy(false);
      }
    }
  }, [
    addToast,
    autoPaintEditActiveRef,
    cessionEditActiveRef,
    cessionPreviewRef,
    exitAutoPaintEditMode,
    logoutBusyRef,
    pendingLogoutIdRef,
    stateRef,
    modalRef,
    resetCessionState,
    resetPrivateStateOnAuthLoss,
    refreshMetadata,
    setLogoutBusy,
    setLogoutUnconfirmed,
    setMobileMenuOpen,
    setModal,
    unmountedRef,
    preparePushLogout,
  ]);

  const handleAuthSuccess = useCallback(
    (nextUser: UserProfile) => {
      pendingLogoutIdRef.current = null;
      setLogoutUnconfirmed(false);
      authGenRef.current += 1;
      apVersionRef.current += 1;
      autoPaintVersionRef.current += 1;
      cancelPendingMetadataRefresh();
      clearPrivateDiplomacy();
      clearUserInitRetry();
      resetAutoPaintEditSession();
      stateRef.current = { ...stateRef.current, user: nextUser };
      userInitializedRef.current = true;
      netWorkerRef.current?.postMessage({
        type: 'syncScreenIdentity',
        initialized: true,
        userId: nextUser.id,
        logoutId: nextUser.logout_id ?? null,
      });
      pendingUserEventsRef.current = [];
      setUser(nextUser);
      clearToasts();
      resetNotifOnAuthSuccess();
      setPendingWar(null);
      setPendingJoinFactionId(null);
      resetCessionStateRef.current();
      setSelectedCell(null);
      selectedInfoRef.current = null;
      clearHoverState();
      notifyInspectListeners();
      setPinnedFactionId(0);
      rejectAllBatchWaitersRef.current('アカウントが切り替わりました');
      exitMultiSelectModeRef.current();
      sentActionQueueRef.current = [];
      const inv = ++nextInspectReqIdRef.current;
      hoverInspectReqIdRef.current = inv;
      selectInspectReqIdRef.current = inv;
      resetWsDisconnectState();
      const nextWsGen = ++wsGenRef.current;
      if (wsAuthIdentityRef) {
        wsAuthIdentityRef.current = {
          wsGen: nextWsGen,
          userId: nextUser.id,
          logoutId: nextUser.logout_id ?? null,
        };
      }
      netWorkerRef.current?.postMessage({
        type: 'reconnect',
        wsUrl: buildWsUrl(),
        wsGen: nextWsGen,
      });
      void refreshMetadata(true);
      void fetchServerNotificationsRef.current({ force: true });
    },
    [
      apVersionRef,
      authGenRef,
      autoPaintVersionRef,
      buildWsUrl,
      cancelPendingMetadataRefresh,
      clearPrivateDiplomacy,
      clearHoverState,
      clearToasts,
      clearUserInitRetry,
      exitMultiSelectModeRef,
      fetchServerNotificationsRef,
      hoverInspectReqIdRef,
      netWorkerRef,
      nextInspectReqIdRef,
      notifyInspectListeners,
      pendingUserEventsRef,
      refreshMetadata,
      rejectAllBatchWaitersRef,
      resetAutoPaintEditSession,
      resetCessionStateRef,
      resetNotifOnAuthSuccess,
      resetWsDisconnectState,
      selectInspectReqIdRef,
      selectedInfoRef,
      sentActionQueueRef,
      setPendingJoinFactionId,
      setPendingWar,
      setPinnedFactionId,
      setSelectedCell,
      setLogoutUnconfirmed,
      pendingLogoutIdRef,
      setUser,
      stateRef,
      userInitializedRef,
      wsGenRef,
    ]
  );

  return {
    openModalSafely,
    handleLogout,
    handleAuthSuccess,
  };
}

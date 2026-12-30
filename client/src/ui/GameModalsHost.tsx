import { metadataState } from './modals/MetadataStatus';
import type { SubscribeGeography } from './hooks/useProtectorateConnectivity';
import type { ActionHelpTopic } from '../shared/protocol';
import { BatchWarActor, sameBatchWarActor, sameBatchWarTargets } from './multiSelect/types';
import { Dispatch, StateUpdater, useRef } from 'preact/hooks';
import { BoardGLRenderer } from '../renderer/glRenderer';
import { AutoPaintConfigResponse } from '../shared/api';
import { AutoPaintTargetsSummary } from '../shared/autoPaint';
import { MultiSelectPlan } from '../shared/multiPaint';
import type { HighlightedLogArea, HighlightedLogTone } from './TopBannerStack';
import { isWebPushSupported } from '../shared/notifications';
import {
  AutoPaintDraft,
  AutoPaintRect,
  AutoPaintTargets,
  ActionMode,
  CeasefireProposal,
  CessionDirection,
  CessionProposalSummary,
  CessionSpan,
  DEFAULT_INITIAL_CORE_QUOTA,
  DiplomacyState,
  FactionSummary,
  normalizeAutoPaintTargets,
  NotificationItem,
  SeasonStatus,
  UserProfile,
} from '../shared/protocol';
import { SharedBoardBuffers } from '../shared/sab';
import { buildDeclareWarScope, type WarScope, singleWarScopeVersion, warWarning } from '../shared/diplomacy';
import { PendingWarAction } from './appHelpers';
import { AbandonConfirmModal, BatchWarConfirmModal, CessionConfirmModal } from './lazyControls';
import type { AbandonPreviewSummary } from '../shared/protocol';
import type { FactionModalTab } from './FactionModal';
import { CessionConfirmState } from './hooks/useCessionController';
import type { AutoPaintSyncExpectation, RegistrationPolicyStatus } from './hooks/useMetadataSync';
import { GlContextStatus, guardGlContextAction } from './hooks/glContextGuard';
import { confirmPendingWarAction } from './hooks/canvasInteraction/sendSingleAction';
import { AddToastFn, RefBox } from './hooks/useNotificationController';
import {
  LazyAuthModal,
  LazyAutoPaintModal,
  LazyCeasefireTermsModal,
  LazyDiplomacyModal,
  LazyFactionModal,
  LazyHelpModal,
  LazyJoinFactionConfirmModal,
  LazyLogsModal,
  LazyNotificationsModal,
  LazyOnlineUsersModal,
  LazyRankingModal,
  LazyWarConfirmModal,
} from './modals/lazyModals';
import { PendingBatchWar, SentBatchActionQueueItem } from './useMultiSelectController';

export type GameModalKind =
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

export interface GameModalsHostProps {
  confirmedSettings?: Pick<SeasonStatus, 'season_id' | 'map_generation'> | null;
  helpTopic?: ActionHelpTopic;
  modal: GameModalKind;
  setModal: Dispatch<StateUpdater<GameModalKind>>;
  user: UserProfile | null;
  season: SeasonStatus;
  registrationPolicyStatus?: RegistrationPolicyStatus;
  factions: FactionSummary[];
  factionMap: Map<number, FactionSummary>;
  myFaction: FactionSummary | undefined;
  diplomacy: DiplomacyState;
  diplomacyLoaded?: boolean;
  acceptedFactions?: string | null;
  failedDiplomacy?: string | null;
  failedFactions?: string | null;
  onOpenAlliance: () => void;
  onOpenPoints?: () => void;
  factionInitialTab: FactionModalTab | undefined;
  onFactionSubscription?: (active: boolean) => void;
  protectorateTabOpenRef?: RefBox<boolean>;
  onProtectorateTabOpen?: () => void;
  wsConnected: boolean;
  boardWidth: number;
  boardHeight: number;
  maxLayers: number;
  availableAp: number;
  onlineUserCount: number | null;
  onlineCountWsGenRef?: RefBox<number>;
  setOnlineUserCount: Dispatch<StateUpdater<number | null>>;
  factionRefreshSeq: number;
  pointRefreshSeq?: number;
  boardSyncSeq?: number;
  subscribeGeography?: SubscribeGeography;
  subscribeLogsLive: (listener: () => void) => () => void;
  logsResetSignal: number;
  subscribeOnlineUsersLive: (listener: () => void) => () => void;
  factionSpawnCell: { x: number; y: number } | null;
  setFactionSpawnCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  selectedCell: { x: number; y: number } | null;
  setSelectedCell: Dispatch<StateUpdater<{ x: number; y: number } | null>>;
  factionCreateDraft: { name: string; colorId: number } | null;
  setFactionCreateDraft: Dispatch<StateUpdater<{ name: string; colorId: number } | null>>;
  factionSpawnPickActiveRef: RefBox<boolean>;
  setFactionSpawnPickActive: Dispatch<StateUpdater<boolean>>;
  selectedInfoRef: RefBox<unknown>;
  buffersRef: RefBox<SharedBoardBuffers | null>;
  rendererRef: RefBox<BoardGLRenderer | null>;
  glContextStatusRef?: RefBox<GlContextStatus>;
  glContextLossSeqRef?: RefBox<number>;
  liveViewGenRef?: RefBox<number>;
  netWorkerRef: RefBox<Worker | null>;
  boardSyncedRef?: RefBox<boolean>;
  boardSyncConnSeqRef?: RefBox<number | null>;
  stateRef: RefBox<{ user: UserProfile | null }>;
  timelapseMode: boolean;
  timelapseModeRef: RefBox<boolean>;
  refreshHoverFromLastMouseRef: RefBox<() => void>;
  nextActionIdRef: RefBox<number>;
  wsGenRef: RefBox<number>;
  sentActionQueueRef: RefBox<SentBatchActionQueueItem[]>;
  showAutoPaintTargets: boolean;
  setShowAutoPaintTargets: Dispatch<StateUpdater<boolean>>;
  autoPaintDraft: AutoPaintDraft | null;
  setAutoPaintDraft: Dispatch<StateUpdater<AutoPaintDraft | null>>;
  autoPaintDraftRef: RefBox<AutoPaintDraft | null>;
  autoPaintModalTargetsRef?: RefBox<AutoPaintTargets | null>;
  autoPaintDraftFactionIdRef: RefBox<number | null>;
  autoPaintDraftRevRef?: RefBox<number>;
  autoPaintModalSaveIdRef?: RefBox<number>;
  autoPaintEditActiveRef?: RefBox<boolean>;
  autoPaintModalCloseRef: RefBox<(() => void) | null>;
  autoPaintModalDirtyRef: RefBox<boolean>;
  clientInstanceId: string;
  recentColors: number[];
  notifications: NotificationItem[];
  browserNotifEnabled: boolean;
  browserNotifPermission: NotificationPermission;
  browserNotifUnsupported: boolean;
  browserNotifFeedback?: { text: string; tone: 'info' | 'success' | 'error' } | null;
  webPushSubscribed: boolean;
  iosPwaHint: boolean;
  notifModalBusyRef: RefBox<boolean>;
  authModalBusyRef?: RefBox<boolean>;
  pendingJoinFactionId: number | null;
  setPendingJoinFactionId: Dispatch<StateUpdater<number | null>>;
  pendingWar: PendingWarAction | null;
  setPendingWar: Dispatch<StateUpdater<PendingWarAction | null>>;
  pendingBatchWar: PendingBatchWar | null;
  setPendingBatchWar: Dispatch<StateUpdater<PendingBatchWar | null>>;
  multiSelectPlan: MultiSelectPlan | null;
  multiSelectPlanRef: RefBox<MultiSelectPlan | null>;
  multiSelectPlanPending: boolean;
  multiSelectPlanPendingRef: RefBox<boolean>;
  cessionConfirm: CessionConfirmState;
  setCessionConfirm: Dispatch<StateUpdater<CessionConfirmState>>;
  cessionBusy: boolean;
  cessionResponseId: number | null;
  cessionFeedback: string | null;
  abandon?: {
    confirmOpen: boolean;
    preview: AbandonPreviewSummary | null;
    previewChangedNotice: string | null;
    busy: boolean;
    onStartEdit: () => void;
    onCancel: () => void;
    onRePreview: () => void;
    onConfirm: () => void;
  };
  readCellOwnerAndTerrain: (
    x: number,
    y: number
  ) => { terrain: number; factionId: number; hasOldCore: boolean } | null;
  notifyInspectListeners: () => void;
  requestOverlayRedraw: () => void;
  addToast: AddToastFn;
  handleAuthSuccess: (nextUser: UserProfile) => void;
  authGenRef?: { current: number };
  isAutoPaintSessionCurrent?: (expected: AutoPaintSyncExpectation) => boolean;
  onAutoPaintSaved: (res: AutoPaintConfigResponse, expected?: AutoPaintSyncExpectation) => void;
  refreshAlliance?: (resolved?: { id: number; generation?: string | null }) => Promise<void>;
  forceRefreshMetadata: () => Promise<void>;
  refreshPointHistory?: () => Promise<void>;
  handleJoinRequestResolved: (applicantUserId: number, requestId: number) => void;
  startAutoPaintEditFromModal: (
    draft: AutoPaintDraft,
    initialTool?: 'rect' | 'cell' | 'capture'
  ) => void;
  recordRecentColor: (cid: number) => void;
  subscribeSummary: import('./hooks/useLiveSignal').SubscribeLive;
  summarizeAutoPaintTargetsSafely: (
    targets: AutoPaintTargets,
    targetLayers: number
  ) => AutoPaintTargetsSummary;
  startCessionEdit: (direction: CessionDirection) => void;
  inspectCessionProposal: (proposalId: number) => Promise<void>;
  cancelPendingCessionPreview?: () => void;
  handleRespondCessionDirect: (proposal: CessionProposalSummary, accept: boolean) => Promise<void>;
  handleCancelCession: (proposalId: number, direction?: CessionDirection) => Promise<void>;
  confirmCessionAction: () => Promise<void>;
  ceasefireModalDraft?: import('./hooks/useCeasefireTermsController').CeasefireTermsModalDraft | null;
  pickingCessionForDraft?: boolean;
  ceasefireTermsBusy?: boolean;
  onOpenCeasefireModal?: (targetFactionId: number, returnModal?: GameModalKind, jointWarId?: number, conference?: boolean) => void;
  onCounterCeasefire?: (proposal: CeasefireProposal, returnModal?: GameModalKind) => void;
  cancelPendingDetail?: () => void;
  onInspectJointCeasefire?: (war: number, partner: number, offerId?: number) => void;
  onInspectCeasefire?: (proposalId: number, fallbackPartnerId?: number) => void;
  onInspectScheduledCeasefire?: (targetFactionId: number) => void;
  onUpdateCeasefireDraft?: (
    updater: (
      prev: import('./hooks/useCeasefireTermsController').CeasefireTermsModalDraft
    ) => import('./hooks/useCeasefireTermsController').CeasefireTermsModalDraft
  ) => void;
  onPickCeasefireCession?: (direction: CessionDirection) => void;
  onSubmitCeasefireDraft?: () => void;
  onCloseCeasefireModal?: () => void;
  beginSelfAcceptCeasefire: (fromFactionId: number) => number | null;
  cancelSelfAcceptCeasefire: (token: number | null) => void;
  confirmSelfAcceptCeasefire: (
    token: number | null,
    fallbackMessage?: string,
    immediate?: boolean
  ) => void;
  handleCeasefireResponded: (fromFactionId: number, accept: boolean, proposalId: number) => void;
  setPinnedFactionId: Dispatch<StateUpdater<number>>;
  focusFaction: (fid: number) => void;
  setHighlightedLogArea: Dispatch<StateUpdater<HighlightedLogArea | null>>;
  focusLogAreaCells: (cells: ReadonlyArray<[number, number]>) => Array<[number, number]>;
  focusLogAreaSpans: (spans: ReadonlyArray<CessionSpan>) => boolean;
  toggleBrowserNotif: () => Promise<void>;
  markAllNotificationsRead: () => void;
  markNotificationsReadByIds: (ids: ReadonlySet<string>) => void;
  handleClearNotificationHistory: () => void;
  runMultiSelectBatch: (
    plan: MultiSelectPlan,
    opts: {
      mode: ActionMode;
      colorId: number;
      approvedWarFactionIds: ReadonlySet<number>;
      expectedActor?: BatchWarActor;
      approvedWarScopes?: ReadonlyMap<number, import('../shared/diplomacy').WarScope>;
    }
  ) => Promise<void>;
}

export interface FactionCreateSelectionSnapshot {
  epoch: number;
  selectedCell: { x: number; y: number } | null;
}

/** 勢力設立応答時に、送信時の選択状態・世代が現行と一致する場合だけ選択セルと調査情報を解除する */
export function cleanupAfterFactionCreate(params: {
  snapshot?: FactionCreateSelectionSnapshot;
  currentEpoch: number;
  currentSelectedCell: { x: number; y: number } | null;
  setFactionSpawnCell: (cell: { x: number; y: number } | null) => void;
  setFactionCreateDraft: (draft: { name: string; colorId: number } | null) => void;
  factionSpawnPickActiveRef: { current: boolean };
  setFactionSpawnPickActive: (active: boolean) => void;
  setSelectedCell: (cell: { x: number; y: number } | null) => void;
  selectedInfoRef: { current: unknown };
  notifyInspectListeners: () => void;
}): boolean {
  params.setFactionSpawnCell(null);
  params.setFactionCreateDraft(null);
  params.factionSpawnPickActiveRef.current = false;
  params.setFactionSpawnPickActive(false);
  const { snapshot, currentEpoch, currentSelectedCell } = params;
  const shouldClear =
    !snapshot ||
    (snapshot.epoch === currentEpoch &&
      snapshot.selectedCell?.x === currentSelectedCell?.x &&
      snapshot.selectedCell?.y === currentSelectedCell?.y);
  if (shouldClear) {
    params.setSelectedCell(null);
    params.selectedInfoRef.current = null;
    params.notifyInspectListeners();
  }
  return shouldClear;
}

/**
 * 各種モーダルおよび確認ダイアログの遅延マウントとプロップス配線をまとめるホストコンポーネント
 */
export function GameModalsHost({
  modal,
  confirmedSettings,
  helpTopic,
  setModal,
  user,
  season,
  registrationPolicyStatus = 'ready',
  factions,
  factionMap,
  myFaction,
  diplomacy,
  diplomacyLoaded = true, acceptedFactions, failedDiplomacy, failedFactions,
  onOpenAlliance,
  onOpenPoints,
  factionInitialTab,
  onFactionSubscription,
  protectorateTabOpenRef,
  onProtectorateTabOpen,
  wsConnected,
  boardWidth,
  boardHeight,
  maxLayers,
  availableAp,
  onlineUserCount,
  onlineCountWsGenRef,
  setOnlineUserCount,
  factionRefreshSeq,
  pointRefreshSeq,
  boardSyncSeq = 0,
  subscribeGeography,
  subscribeLogsLive,
  logsResetSignal,
  subscribeOnlineUsersLive,
  factionSpawnCell,
  setFactionSpawnCell,
  selectedCell,
  setSelectedCell,
  factionCreateDraft,
  setFactionCreateDraft,
  factionSpawnPickActiveRef,
  setFactionSpawnPickActive,
  selectedInfoRef,
  buffersRef,
  rendererRef,
  glContextStatusRef,
  glContextLossSeqRef,
  liveViewGenRef,
  netWorkerRef,
  boardSyncedRef,
  boardSyncConnSeqRef,
  stateRef,
  timelapseMode,
  timelapseModeRef,
  refreshHoverFromLastMouseRef,
  nextActionIdRef,
  wsGenRef,
  sentActionQueueRef,
  showAutoPaintTargets,
  setShowAutoPaintTargets,
  autoPaintDraft,
  setAutoPaintDraft,
  autoPaintDraftRef,
  autoPaintModalTargetsRef,
  autoPaintDraftFactionIdRef,
  autoPaintDraftRevRef,
  autoPaintModalSaveIdRef,
  autoPaintEditActiveRef,
  autoPaintModalCloseRef,
  autoPaintModalDirtyRef,
  clientInstanceId,
  recentColors,
  notifications,
  browserNotifEnabled,
  browserNotifPermission,
  browserNotifUnsupported,
  browserNotifFeedback,
  webPushSubscribed,
  iosPwaHint,
  notifModalBusyRef,
  authModalBusyRef,
  pendingJoinFactionId,
  setPendingJoinFactionId,
  pendingWar,
  setPendingWar,
  pendingBatchWar,
  setPendingBatchWar,
  multiSelectPlan,
  multiSelectPlanRef,
  multiSelectPlanPending,
  multiSelectPlanPendingRef,
  cessionConfirm,
  setCessionConfirm,
  cessionBusy,
  cessionResponseId,
  cessionFeedback,
  abandon,
  readCellOwnerAndTerrain,
  notifyInspectListeners,
  requestOverlayRedraw,
  addToast,
  handleAuthSuccess,
  authGenRef,
  isAutoPaintSessionCurrent,
  onAutoPaintSaved,
  refreshAlliance,
  forceRefreshMetadata, refreshPointHistory,
  handleJoinRequestResolved,
  startAutoPaintEditFromModal,
  recordRecentColor,
  subscribeSummary,
  summarizeAutoPaintTargetsSafely,
  startCessionEdit,
  inspectCessionProposal,
  cancelPendingCessionPreview,
  handleRespondCessionDirect,
  handleCancelCession,
  confirmCessionAction,
  ceasefireModalDraft = null,
  pickingCessionForDraft = false,
  ceasefireTermsBusy = false,
  onOpenCeasefireModal,
  onCounterCeasefire,
  cancelPendingDetail,
  onInspectJointCeasefire,
  onInspectCeasefire,
  onInspectScheduledCeasefire,
  onUpdateCeasefireDraft,
  onPickCeasefireCession,
  onSubmitCeasefireDraft,
  onCloseCeasefireModal,
  beginSelfAcceptCeasefire,
  cancelSelfAcceptCeasefire,
  confirmSelfAcceptCeasefire,
  handleCeasefireResponded,
  setPinnedFactionId,
  focusFaction,
  setHighlightedLogArea,
  focusLogAreaCells,
  focusLogAreaSpans,
  toggleBrowserNotif,
  markAllNotificationsRead,
  markNotificationsReadByIds,
  handleClearNotificationHistory,
  runMultiSelectBatch,
}: GameModalsHostProps) {
  const handleHighlightCells = (
    cells: Array<[number, number]>,
    label: string,
    tone?: HighlightedLogTone
  ): boolean => {
    if (timelapseModeRef.current) {
      addToast('タイムラプス再生中は範囲ハイライトを表示できません', 'info');
      return false;
    }
    const valid = focusLogAreaCells(cells);
    if (valid.length === 0) return false;
    setModal(null);
    setPinnedFactionId(0);
    setSelectedCell(null);
    selectedInfoRef.current = null;
    notifyInspectListeners();
    setHighlightedLogArea({ cells: valid, label, ...(tone ? { tone } : {}) });
    return true;
  };

  const handleHighlightSpans = (spans: CessionSpan[], label: string): boolean => {
    if (timelapseModeRef.current) {
      addToast('タイムラプス再生中は範囲ハイライトを表示できません', 'info');
      return false;
    }
    if (!focusLogAreaSpans(spans)) return false;
    setModal(null);
    setPinnedFactionId(0);
    setSelectedCell(null);
    selectedInfoRef.current = null;
    notifyInspectListeners();
    setHighlightedLogArea({ spans, label });
    return true;
  };

  // モーダルを閉じても残る親で、通知を受け取れる本人と盤面を追跡する。
  const authGeneration = authGenRef?.current;
  const pointsOwner = JSON.stringify([authGeneration, user?.id, user?.logout_id, user?.faction_id,
    season.season_id, season.map_generation, diplomacy.points_generation]);
  const pointsOwnerRef = useRef(pointsOwner);
  pointsOwnerRef.current = pointsOwner;
  const factionCreateSelectionEpochRef = useRef(0);
  const lastTrackedSelectionRef = useRef<{ x: number; y: number } | null>(selectedCell);
  if (
    lastTrackedSelectionRef.current?.x !== selectedCell?.x ||
    lastTrackedSelectionRef.current?.y !== selectedCell?.y
  ) {
    lastTrackedSelectionRef.current = selectedCell;
    factionCreateSelectionEpochRef.current += 1;
  }

  const board = String(season.season_id) + ':' + season.map_generation;
  const worldReady = diplomacyLoaded && season.map_generation != null &&
    diplomacy.season_id === season.season_id && diplomacy.map_generation === season.map_generation;
  const first = factions[0];
  const listBoard = (factions as typeof factions & { boardGeneration?: string }).boardGeneration ??
    (first ? String(first.season_id) + ':' + first.map_generation : acceptedFactions);
  const listReady = season.map_generation != null && acceptedFactions === board && listBoard === board;
  const currentFactions = listReady ? factions : [];
  const worldState = metadataState(worldReady, failedDiplomacy === board);
  const rankingState = metadataState(listReady, failedFactions === board);

  return (
    <>
      {modal === 'auth' && (
        <LazyAuthModal
          authGenRef={authGenRef}
          inviteRequired={registrationPolicyStatus === 'ready' ? Boolean(season.invite_required) : false}
          turnstileSiteKey={registrationPolicyStatus === 'ready' ? (season.turnstile_site_key ?? null) : null}
          registrationPolicyStatus={registrationPolicyStatus}
          onRetryRegistrationPolicy={() => {
            void forceRefreshMetadata();
          }}
          onBusyChange={(b) => {
            if (authModalBusyRef) {
              authModalBusyRef.current = b;
            }
          }}
          onClose={() => setModal(null)}
          onAuthSuccess={handleAuthSuccess}
          onToast={addToast}
        />
      )}
      {modal === 'faction' && (() => {
        const candidateSpawn =
          factionSpawnCell ?? (user && user.faction_id <= 0 ? selectedCell : null);
        const validSpawnCell =
          candidateSpawn &&
          (() => {
            const m = readCellOwnerAndTerrain(candidateSpawn.x, candidateSpawn.y);
            return m ? m.terrain === 1 && m.factionId === 0 && !m.hasOldCore : false;
          })()
            ? candidateSpawn
            : null;
        return (
          <LazyFactionModal
            isPointsOwnerCurrent={() => authGenRef?.current === authGeneration && pointsOwnerRef.current === pointsOwner}
            refreshAlliance={refreshAlliance}
            key={JSON.stringify([authGenRef?.current, user?.id, user?.logout_id, user?.faction_id,
              season.season_id, season.map_generation])}
            user={user}
            factions={factions}
            diplomacy={diplomacy}
            ceasefireProposalTicks={season.game_rules?.ceasefire_proposal_ticks}
            ceasefireGraceTicks={season.game_rules?.ceasefire_grace_ticks}
            ceasefireDurationTicks={season.game_rules?.ceasefire_duration_ticks}
            pointUnit={season.point_unit}
            pointApDistributionCost={season.game_rules?.point_ap_distribution_cost}
            pointApDistributionTicks={season.game_rules?.point_ap_distribution_ticks}
            apRefillMin={season.ap_config?.refill_min}
            apRefillMax={season.ap_config?.refill_max}
            pointApGrantCooldownTicks={season.game_rules?.point_ap_grant_cooldown_ticks}
            pointSettlementIntervalTicks={season.game_rules?.point_settlement_interval_ticks}
            nextPointSettlementInTicks={season.next_point_settlement_in_ticks}
            seasonId={season.season_id}
            phase={season.phase}
            wsConnected={wsConnected}
            initialTab={factionInitialTab}
            protectorateTabOpenRef={protectorateTabOpenRef}
            onProtectorateTabOpen={onProtectorateTabOpen}
            refreshSeq={factionRefreshSeq}
            pointRefreshSeq={pointRefreshSeq}
            boardSyncSeq={boardSyncSeq}
            subscribeGeography={subscribeGeography}
            maxNameLen={season.faction_name_max_len}
            initialCoreQuota={season.game_rules?.initial_core_quota ?? DEFAULT_INITIAL_CORE_QUOTA}
            factionProtectionTicks={season.game_rules?.faction_protection_ticks ?? 20}
            spawnCell={validSpawnCell}
            claimCost={season.cost_config?.claim_cost ?? 1}
            initialDraft={factionCreateDraft}
            timelapseMode={timelapseMode}
            onStartPickSpawnCell={(draft) => {
              if (timelapseModeRef.current) {
                addToast(
                  'タイムラプス再生中はマップから設立地点を選択できません。再生を終了してから操作してください',
                  'info'
                );
                return;
              }
              setFactionCreateDraft(draft);
              factionSpawnPickActiveRef.current = true;
              setFactionSpawnPickActive(true);
              setModal(null);
            }}
            onCaptureFactionCreateSelection={() => ({
              epoch: factionCreateSelectionEpochRef.current,
              selectedCell: lastTrackedSelectionRef.current
                ? { x: lastTrackedSelectionRef.current.x, y: lastTrackedSelectionRef.current.y }
                : null,
            })}
            onFactionCreated={(snapshot) => {
              cleanupAfterFactionCreate({
                snapshot,
                currentEpoch: factionCreateSelectionEpochRef.current,
                currentSelectedCell: lastTrackedSelectionRef.current,
                setFactionSpawnCell,
                setFactionCreateDraft,
                factionSpawnPickActiveRef,
                setFactionSpawnPickActive,
                setSelectedCell,
                selectedInfoRef,
                notifyInspectListeners,
              });
            }}
            onClose={() => {
              setFactionCreateDraft(null);
              setModal(null);
            }}
            onRefreshHistory={refreshPointHistory}
            onRefresh={forceRefreshMetadata}
            onJoinRequestResolved={handleJoinRequestResolved}
            onStartCessionEdit={(dir) => startCessionEdit(dir)}
            onStartAbandonEdit={abandon?.onStartEdit}
            cessionBusy={cessionBusy}
            cessionResponseId={cessionResponseId}
            cessionFeedback={cessionFeedback}
            onInspectCession={(proposalId) => void inspectCessionProposal(proposalId)}
            onCancelCessionPreview={cancelPendingCessionPreview}
            onRequestRespondCession={(proposal, accept) =>
              void handleRespondCessionDirect(proposal, accept)
            }
            onCancelCession={(proposalId, dir) => void handleCancelCession(proposalId, dir)}
            onOpenCeasefireModal={
              onOpenCeasefireModal
                ? (targetFid, war, conference) => onOpenCeasefireModal(targetFid, 'faction', war, conference)
                : undefined
            }
            onCounterCeasefire={
              onCounterCeasefire ? (p) => onCounterCeasefire(p, 'faction') : undefined
            }
            cancelPendingDetail={cancelPendingDetail}
            onInspectJointCeasefire={onInspectJointCeasefire} onInspectCeasefire={onInspectCeasefire}
            onInspectScheduledCeasefire={onInspectScheduledCeasefire}
            onCeasefireAcceptStart={beginSelfAcceptCeasefire}
            onCeasefireAcceptCancel={cancelSelfAcceptCeasefire}
            onCeasefireAcceptConfirmed={confirmSelfAcceptCeasefire}
            onCeasefireResponded={handleCeasefireResponded}
            onToast={addToast}
          />
        );
      })()}
      {modal === 'autopaint' && (
        <LazyAutoPaintModal
          key={`${authGenRef?.current}:${user?.faction_id}`}
          user={user}
          myFaction={myFaction ?? null}
          factions={factions}
          diplomacy={diplomacy}
          diplomacyLoaded={diplomacyLoaded}
          phase={season.phase}
          timelapseMode={timelapseMode}
          boardWidth={boardWidth}
          boardHeight={boardHeight}
          maxLayers={maxLayers}
          showAutoPaintTargets={showAutoPaintTargets}
          onToggleShowAutoPaintTargets={setShowAutoPaintTargets}
          draftAutoPaint={autoPaintDraftFactionIdRef.current === user?.faction_id ? autoPaintDraft : null}
          autoPaintDraftRevRef={autoPaintDraftRevRef}
          autoPaintModalSaveIdRef={autoPaintModalSaveIdRef}
          autoPaintModalTargetsRef={autoPaintModalTargetsRef}
          onClearDraftAutoPaint={(opts) => {
            if (opts) {
              if (autoPaintEditActiveRef?.current) {
                return;
              }
              if (
                opts.expectedDraftRev !== undefined &&
                autoPaintDraftRevRef &&
                autoPaintDraftRevRef.current !== opts.expectedDraftRev
              ) {
                return;
              }
              if (
                opts.expectedSaveId !== undefined &&
                autoPaintModalSaveIdRef &&
                autoPaintModalSaveIdRef.current !== opts.expectedSaveId
              ) {
                return;
              }
              if ('expectedDraft' in opts && autoPaintDraftRef.current !== opts.expectedDraft) {
                return;
              }
            }
            autoPaintDraftFactionIdRef.current = null;
            autoPaintDraftRef.current = null;
            if (autoPaintDraftRevRef) {
              autoPaintDraftRevRef.current += 1;
            }
            setAutoPaintDraft(null);
            requestOverlayRedraw();
          }}
          onSyncDraftAutoPaint={(draft) => {
            const norm: AutoPaintDraft = {
              ...draft,
              targets: normalizeAutoPaintTargets(draft.targets),
            };
            autoPaintDraftFactionIdRef.current = stateRef.current.user?.faction_id ?? null;
            autoPaintDraftRef.current = norm;
            if (autoPaintDraftRevRef) {
              autoPaintDraftRevRef.current += 1;
            }
            setAutoPaintDraft(norm);
            requestOverlayRedraw();
          }}
          onStartMapSelectAutoPaint={startAutoPaintEditFromModal}
          onFocusAutoPaintRect={(rect: AutoPaintRect, index?: number) => {
            const x1 = Math.min(rect.x1, rect.x2);
            const x2 = Math.max(rect.x1, rect.x2);
            const y1 = Math.min(rect.y1, rect.y2);
            const y2 = Math.max(rect.y1, rect.y2);
            const spans: CessionSpan[] = [];
            for (let yy = y1; yy <= y2; yy++) {
              spans.push([yy, x1, x2]);
            }
            const rectNum = typeof index === 'number' ? `#${index + 1} ` : '';
            if (handleHighlightSpans(spans, `自動塗り範囲 ${rectNum}(${x1},${y1})〜(${x2},${y2})`)) {
              setShowAutoPaintTargets(true);
            }
          }}
          onFocusAutoPaintCell={(cell) => {
            if (handleHighlightCells([[cell.x, cell.y]], `自動塗りマス (${cell.x}, ${cell.y})`)) {
              setShowAutoPaintTargets(true);
            }
          }}
          recentColors={recentColors}
          onRecordRecentColor={recordRecentColor}
          subscribeSummary={subscribeSummary}
          summarizeTargets={summarizeAutoPaintTargetsSafely}
          onOpenAuth={() => setModal('auth')}
          onOpenFaction={() => setModal('faction')}
          onClose={() => setModal(null)}
          closeHandlerRef={autoPaintModalCloseRef}
          clientInstanceId={clientInstanceId}
          authGenRef={authGenRef}
          modalDirtyRef={autoPaintModalDirtyRef}
          isAutoPaintSessionCurrent={isAutoPaintSessionCurrent}
          onAutoPaintSaved={onAutoPaintSaved}
          onRefresh={forceRefreshMetadata}
          onToast={addToast}
        />
      )}
      {modal === 'diplomacy' && (
        <LazyDiplomacyModal
          onRetry={forceRefreshMetadata}
          diplomacyState={worldState}
          factionState={rankingState}
          factions={currentFactions}
          diplomacy={diplomacy}
          onClose={() => setModal(null)}
        />
      )}
      {modal === 'ranking' && (
        <LazyRankingModal
          onRetry={forceRefreshMetadata}
          factionState={rankingState}
          onFactionSubscription={onFactionSubscription}
          factions={currentFactions}
          diplomacy={worldReady ? diplomacy : undefined}
          phase={season.phase}
          seasonId={season.season_number ?? season.season_id}
          apiSeasonId={season.season_id}
          mapGeneration={season.map_generation ?? diplomacy.map_generation ?? 0}
          resetSignal={logsResetSignal}
          pointUnit={season.point_unit}
          pointSettlementIntervalTicks={season.game_rules?.point_settlement_interval_ticks}
          onHighlightFaction={(fid) => {
            setPinnedFactionId(fid);
            focusFaction(fid);
            const f = factionMap.get(fid);
            if (f) {
              addToast(`「${f.name}」の領土を点滅ハイライトしています`, 'info');
            }
          }}
          onClose={() => setModal(null)}
        />
      )}
      {modal === 'logs' && (
        <LazyLogsModal
          key={`${user?.id}:${user?.faction_id}:${Boolean(user?.permissions.can_manage_members)}`}
          factions={factions}
          currentUserId={user?.id}
          currentFactionId={user?.faction_id}
          currentCanManageMembers={Boolean(user?.permissions.can_manage_members)}
          subscribeLiveSignal={subscribeLogsLive}
          resetSignal={logsResetSignal}
          onJumpToCoord={(x, y) => {
            const bw = buffersRef.current?.boardWidth ?? boardWidth;
            const bh = buffersRef.current?.boardHeight ?? boardHeight;
            if (x < 0 || y < 0 || x >= bw || y >= bh) {
              addToast('盤面範囲外の座標です', 'info');
              return;
            }
            setModal(null);
            if (timelapseModeRef.current) {
              addToast('タイムラプス再生中は座標ジャンプできません', 'info');
              return;
            }
            setHighlightedLogArea(null);
            rendererRef.current?.focusOn(x + 0.5, y + 0.5, 12);
            setSelectedCell({ x, y });
            refreshHoverFromLastMouseRef.current();
          }}
          onHighlightCells={handleHighlightCells}
          onHighlightSpans={handleHighlightSpans}
          onFocusFaction={(fid) => {
            setModal(null);
            setHighlightedLogArea(null);
            setPinnedFactionId(fid);
            focusFaction(fid);
            const f = factionMap.get(fid);
            if (f) {
              addToast(`「${f.name}」の領土を点滅ハイライトしています`, 'info');
            }
          }}
          onClose={() => setModal(null)}
        />
      )}
      {modal === 'notifications' && (
        <LazyNotificationsModal
          refreshAlliance={refreshAlliance}
          key={authGenRef?.current}
          onOpenAlliance={onOpenAlliance}
          onOpenPoints={onOpenPoints}
          user={user}
          factions={factions}
          diplomacy={diplomacy}
          phase={season.phase}
          pointUnit={season.point_unit}
          wsConnected={wsConnected}
          notifications={notifications}
          browserNotifEnabled={browserNotifEnabled}
          browserNotifPermission={browserNotifPermission}
          browserNotifUnsupported={browserNotifUnsupported && !isWebPushSupported()}
          browserNotifFeedback={browserNotifFeedback}
          webPushActive={webPushSubscribed}
          iosPwaHint={iosPwaHint}
          onToggleBrowserNotif={() => void toggleBrowserNotif()}
          onMarkAllRead={markAllNotificationsRead}
          onMarkReadByIds={markNotificationsReadByIds}
          onBusyChange={(b) => {
            notifModalBusyRef.current = b;
          }}
          onClearHistory={handleClearNotificationHistory}
          onCounterCeasefire={
            onCounterCeasefire ? (p) => onCounterCeasefire(p, 'notifications') : undefined
          }
          onProposeJointCeasefire={onOpenCeasefireModal && ((partner, war, conference) => onOpenCeasefireModal(partner, 'notifications', war, conference))}
          onInspectJointCeasefire={onInspectJointCeasefire}
          onInspectCeasefire={onInspectCeasefire}
          onCeasefireAcceptStart={beginSelfAcceptCeasefire}
          onCeasefireAcceptCancel={cancelSelfAcceptCeasefire}
          onCeasefireAcceptConfirmed={confirmSelfAcceptCeasefire}
          onCeasefireResponded={handleCeasefireResponded}
          cessionBusy={cessionBusy}
          cessionResponseId={cessionResponseId}
          cessionFeedback={cessionFeedback}
          onInspectCession={(proposalId) => void inspectCessionProposal(proposalId)}
          onCancelCessionPreview={cancelPendingCessionPreview}
          onRequestRespondCession={(proposal, accept) =>
            void handleRespondCessionDirect(proposal, accept)
          }
          onJoinRequestResolved={handleJoinRequestResolved}
          onHighlightCells={handleHighlightCells}
          onClose={() => setModal(null)}
          onRefresh={forceRefreshMetadata}
          onToast={addToast}
        />
      )}
      {modal === 'help' && (
        <LazyHelpModal confirmedSettings={confirmedSettings} initialTopic={helpTopic} season={season} onClose={() => setModal(null)} />
      )}
      {modal === 'online' && (
        <LazyOnlineUsersModal
          boardKey={JSON.stringify([season.season_id, season.map_generation])}
          currentUserId={user?.id ?? null}
          liveCount={onlineUserCount}
          onlineCountWsGenRef={onlineCountWsGenRef}
          subscribeLiveSignal={subscribeOnlineUsersLive}
          factionMap={factionMap}
          onHighlightFaction={(fid) => {
            setPinnedFactionId(fid);
            focusFaction(fid);
            const f = factionMap.get(fid);
            if (f) {
              addToast(`「${f.name}」の領土を点滅ハイライトしています`, 'info');
            }
          }}
          onSyncedCount={(cnt) => setOnlineUserCount(cnt)}
          onClose={() => setModal(null)}
        />
      )}
      {modal === null &&
        season.phase === 'active' &&
        pendingJoinFactionId !== null &&
        user &&
        user.faction_id <= 0 &&
        factionMap.has(pendingJoinFactionId) && (
          <LazyJoinFactionConfirmModal
            faction={factionMap.get(pendingJoinFactionId)!}
            user={user}
            phase={season.phase}
            onCancel={() => setPendingJoinFactionId(null)}
            onOpenFactionModal={() => {
              setPendingJoinFactionId(null);
              setModal('faction');
            }}
            onRefresh={forceRefreshMetadata}
            onToast={addToast}
          />
        )}
      {modal === null &&
        !timelapseMode &&
        pendingWar &&
        (pendingWar.liveViewGen === undefined ||
          liveViewGenRef === undefined ||
          pendingWar.liveViewGen === liveViewGenRef.current) && (() => {
        // 初回・再確認とも警告文と同じ描画時点の外交情報を固定する。
        const actor = user?.faction_id ?? 0;
        const warScopeVersion = singleWarScopeVersion(diplomacy, actor, pendingWar.targetFactionId);
        return (
        <LazyWarConfirmModal
          warning={warWarning(diplomacy, user?.faction_id ?? 0, [pendingWar.targetFactionId], factionMap)}
          targetFactionName={
            factionMap.get(pendingWar.targetFactionId)?.name ??
            `勢力 #${pendingWar.targetFactionId}`
          }
          targetColorId={factionMap.get(pendingWar.targetFactionId)?.color_id ?? 0}
          x={pendingWar.x}
          y={pendingWar.y}
          costAp={pendingWar.costAp}
          availableAp={availableAp}
          myProtectionRemainingTicks={myFaction?.protection_remaining_ticks ?? 0}
          onCancel={() => setPendingWar(null)}
          onConfirm={() => {
            if (warScopeVersion === undefined) void forceRefreshMetadata();
            confirmPendingWarAction(
              {
                netWorkerRef,
                nextActionIdRef,
                wsGenRef,
                sentActionQueueRef,
                boardSyncConnSeqRef,
                glContextLossSeqRef,
                glContextStatusRef,
                liveViewGenRef,
                timelapseModeRef,
                boardSyncedRef,
                stateRef,
                addToast,
                setPendingWar,
              },
              { ...pendingWar, warScopeVersion },
              user
            );
          }}
        />
      );})()}
      {modal === null && !timelapseMode && pendingBatchWar && multiSelectPlan && multiSelectPlan.warTargets.length > 0 && (() => {
        if (!sameBatchWarActor(pendingBatchWar, user)) return null;
        if (!sameBatchWarTargets(pendingBatchWar.factionIds, multiSelectPlan.warTargets)) return null;
        const withoutWar = multiSelectPlan.withoutWar;
        const nonWarExecCount = withoutWar?.executable.length ?? 0;
        const nonWarCostAp = withoutWar?.totalCostAp ?? 0;
        const nonWarEnclaveCount = withoutWar?.enclaveCount ?? 0;
        const nonWarBlockedCount = withoutWar?.blockedCount ?? 0;
        return (
          <BatchWarConfirmModal
            key={pendingBatchWar.revision}
            changed={pendingBatchWar.revision > 0}
            warning={warWarning(diplomacy, user?.faction_id ?? 0, multiSelectPlan.warTargets.map(t => t.factionId), factionMap)}
            warTargets={multiSelectPlan.warTargets}
            factionMap={factionMap}
            totalExecCount={multiSelectPlan.executable.length}
            totalActionCount={multiSelectPlan.totalActionCount}
            totalCostAp={multiSelectPlan.totalCostAp}
            nonWarExecCount={nonWarExecCount}
            nonWarActionCount={withoutWar?.totalActionCount}
            nonWarCostAp={nonWarCostAp}
            nonWarEnclaveCount={nonWarEnclaveCount}
            nonWarBlockedCount={nonWarBlockedCount}
            planPending={multiSelectPlanPending}
            availableAp={availableAp}
            myProtectionRemainingTicks={myFaction?.protection_remaining_ticks ?? 0}
            onCancel={() => setPendingBatchWar(null)}
            onConfirmAll={() => {
              if (guardGlContextAction(glContextStatusRef?.current, addToast)) {
                setPendingBatchWar(null);
                return;
              }
              const target = pendingBatchWar;
              if (!sameBatchWarActor(target, stateRef.current.user)) {
                setPendingBatchWar(null);
                return;
              }
              const latestPlan = multiSelectPlanRef.current;
              if (multiSelectPlanPendingRef.current || latestPlan !== multiSelectPlan || !latestPlan ||
                  !sameBatchWarTargets(target.factionIds, latestPlan.warTargets)) return;
              const approvedWarScopes = new Map<number, WarScope>();
              const myFid = user?.faction_id ?? 0;
              if (myFid > 0) {
                for (const targetFid of target.factionIds) {
                  const scope = buildDeclareWarScope(diplomacy, myFid, [targetFid]);
                  approvedWarScopes.set(targetFid, scope);
                }
              }
              setPendingBatchWar(null);
              void runMultiSelectBatch(latestPlan, {
                mode: target.mode,
                colorId: target.colorId,
                approvedWarFactionIds: target.factionIds,
                expectedActor: {
                  userId: target.userId,
                  logoutId: target.logoutId,
                  factionId: target.factionId,
                },
                approvedWarScopes,
              });
            }}
            onConfirmWithoutWar={() => {
              if (guardGlContextAction(glContextStatusRef?.current, addToast)) {
                setPendingBatchWar(null);
                return;
              }
              const target = pendingBatchWar;
              if (!sameBatchWarActor(target, stateRef.current.user)) {
                setPendingBatchWar(null);
                return;
              }
              const latestPlan = multiSelectPlanRef.current;
              if (multiSelectPlanPendingRef.current || latestPlan !== multiSelectPlan || !latestPlan) return;
              const sub = latestPlan.withoutWar;
              setPendingBatchWar(null);
              if (!sub || sub.executable.length === 0 || (sub.blockedCount ?? 0) > 0) return;
              const filteredPlan: MultiSelectPlan = {
                ...latestPlan,
                executable: sub.executable,
                totalCostAp: sub.totalCostAp,
                totalActionCount: sub.totalActionCount,
                insufficientAp: sub.insufficientAp,
                enclaveCount: sub.enclaveCount,
                coreDistancePenaltyCount: sub.coreDistancePenaltyCount,
                counts: sub.counts,
                warTargets: [],
              };
              void runMultiSelectBatch(filteredPlan, {
                mode: target.mode,
                colorId: target.colorId,
                approvedWarFactionIds: new Set(),
                expectedActor: {
                  userId: target.userId,
                  logoutId: target.logoutId,
                  factionId: target.factionId,
                },
              });
            }}
          />
        );
      })()}
      {!timelapseMode && abandon?.confirmOpen && abandon.preview && (
        <AbandonConfirmModal
          preview={abandon.preview}
          previewChangedNotice={abandon.previewChangedNotice}
          pointUnit={season.point_unit}
          settlementIntervalTicks={season.game_rules?.point_settlement_interval_ticks}
          busy={abandon.busy}
          onCancel={abandon.onCancel}
          onRePreview={abandon.onRePreview}
          onConfirm={abandon.onConfirm}
        />
      )}
      {!timelapseMode && cessionConfirm && (() => {
        if (cessionConfirm.kind === 'propose' && myFaction) {
          const targetFac = factionMap.get(cessionConfirm.targetFactionId);
          const targetName = targetFac?.name ?? `勢力 #${cessionConfirm.targetFactionId}`;
          const targetColor = targetFac?.color_id ?? 0;
          const isRequest = cessionConfirm.direction === 'request';
          return (
            <CessionConfirmModal
              kind="propose"
              checking={cessionConfirm.checking}
              direction={cessionConfirm.direction}
              mode={cessionConfirm.mode}
              fromFactionName={isRequest ? targetName : myFaction.name}
              fromColorId={isRequest ? targetColor : myFaction.color_id}
              toFactionName={isRequest ? myFaction.name : targetName}
              toColorId={isRequest ? myFaction.color_id : targetColor}
              cellCount={cessionConfirm.cellCount}
              coreCount={cessionConfirm.coreCount}
              annexationMembers={cessionConfirm.annexationMembers}
              absorbedDebt={
                cessionConfirm.absorbedDebt !== undefined
                  ? cessionConfirm.absorbedDebt
                  : (() => {
                      if (cessionConfirm.mode !== 'all') return null;
                      const fromPts = isRequest ? targetFac?.points : myFaction.points;
                      return typeof fromPts === 'number' && fromPts < 0 ? fromPts : null;
                    })()
              }
              pointUnit={season.point_unit}
              busy={cessionBusy}
              onCancel={() => setCessionConfirm(null)}
              onConfirm={() => void confirmCessionAction()}
            />
          );
        }
        if (cessionConfirm.kind === 'accept' || cessionConfirm.kind === 'reject') {
          const fromFac = factionMap.get(cessionConfirm.fromFactionId);
          const toFac = factionMap.get(cessionConfirm.toFactionId);
          return (
            <CessionConfirmModal
              kind={cessionConfirm.kind}
              direction={cessionConfirm.direction}
              mode={cessionConfirm.mode}
              fromFactionName={fromFac?.name ?? `勢力 #${cessionConfirm.fromFactionId}`}
              fromColorId={fromFac?.color_id ?? 0}
              toFactionName={toFac?.name ?? `勢力 #${cessionConfirm.toFactionId}`}
              toColorId={toFac?.color_id ?? 0}
              cellCount={cessionConfirm.cellCount}
              coreCount={cessionConfirm.coreCount}
              annexationMembers={cessionConfirm.kind === 'accept' ? cessionConfirm.annexationMembers : null}
              absorbedDebt={cessionConfirm.kind === 'accept' ? (cessionConfirm.absorbedDebt ?? null) : null}
              pointUnit={season.point_unit}
              isExpired={cessionConfirm.kind === 'reject' ? cessionConfirm.isExpired : undefined}
              busy={cessionBusy}
              onCancel={() => setCessionConfirm(null)}
              onConfirm={() => void confirmCessionAction()}
            />
          );
        }
        return null;
      })()}
      {!timelapseMode &&
        modal === null &&
        ceasefireModalDraft &&
        !pickingCessionForDraft &&
        user &&
        user.faction_id > 0 &&
        onUpdateCeasefireDraft &&
        onPickCeasefireCession &&
        onSubmitCeasefireDraft &&
        onCloseCeasefireModal && (
          <LazyCeasefireTermsModal
            draft={ceasefireModalDraft}
            myFactionId={user.faction_id}
            factionMap={factionMap}
            diplomacy={diplomacy}
            ceasefireProposalTicks={season.game_rules?.ceasefire_proposal_ticks ?? 20}
            ceasefireGraceTicks={season.game_rules?.ceasefire_grace_ticks ?? 10}
            ceasefireDurationTicks={season.game_rules?.ceasefire_duration_ticks ?? 50}
            pointUnit={season.point_unit}
            boardSyncSeq={boardSyncSeq}
            subscribeGeography={subscribeGeography}
            busy={ceasefireTermsBusy}
            onUpdateDraft={onUpdateCeasefireDraft}
            onPickCession={onPickCeasefireCession}
            onSubmit={onSubmitCeasefireDraft}
            onClose={onCloseCeasefireModal}
          />
        )}
    </>
  );
}

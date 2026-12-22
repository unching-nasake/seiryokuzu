import { vi } from 'vitest';
import { DiplomacyState, SeasonStatus, UserProfile } from '../../shared/protocol';
import { ServerEventDeps } from './processServerEvent';

export function createMockUser(overrides?: Partial<UserProfile>): UserProfile {
  return {
    id: 10,
    username: 'alice',
    role: 'player',
    faction_id: 1,
    ap: 50,
    max_ap: 100,
    permissions: {
      is_leader: true,
      is_vice_leader: false,
      can_declare_war: true,
      can_ceasefire: true,
      can_manage_members: true,
      can_recolor: true,
    },
    ...overrides,
  } as UserProfile;
}

export function createMockSeason(overrides?: Partial<SeasonStatus>): SeasonStatus {
  return {
    season_id: 2,
    phase: 'active',
    tick_number: 5,
    next_tick_unix: 999999,
    board_width: 64, board_height: 64,
    ...overrides,
  } as SeasonStatus;
}

export function createMockDiplomacy(): DiplomacyState {
  return {
    wars: [],
    ceasefire_proposals: [],
    truces: [],
    cession_proposals: [],
  };
}

export function createMockDeps(overrides?: Partial<ServerEventDeps>): ServerEventDeps {
  const user = createMockUser();
  const season = createMockSeason();
  const diplomacy = createMockDiplomacy();

  return {
    stateRef: {
      current: {
        boardWidth: 64, boardHeight: 64,
        user,
        factions: [
          {
            id: 1,
            name: '自勢力',
            color_id: 2,
            territory_count: 10,
            core_count: 1,
            member_count: 1,
            join_policy: 0,
            protection_remaining_ticks: 3,
          } as never,
        ],
        diplomacy,
        season,
      },
    },
    modalRef: { current: null },
    unmountedRef: { current: false },
    seasonInitializedRef: { current: true },
    appliedDiplomacySeqRef: { current: 0 },
    authGenRef: { current: 0 },
    apVersionRef: { current: 0 },
    wsGenRef: { current: 1 },
    seasonStatusGenRef: { current: 0 },
    userGenRef: { current: 0 },
    appliedUserGenRef: { current: 0 },
    joinCheckGenRef: { current: 0 },
    listFactionsGenRef: { current: 0 },
    diplomacyGenRef: { current: 0 },
    replayContextRef: { current: null },
    replayItemQueuedAtRef: { current: 0 },
    notifSeqRef: { current: 0 },
    resolvedJoinReqSeqRef: { current: new Map() },
    joinPermRevokedSeqRef: { current: 0 },
    recentSelfAcceptedCeasefireRef: { current: [] },
    onNotificationsRead: vi.fn(),
    cessionPreviewRef: { current: null },
    knownPhaseRef: { current: 'active' },
    knownSeasonIdRef: { current: 2 },
    knownEndgameBoostRef: { current: false },
    knownEndgameSeasonIdRef: { current: 2 },
    labelDirtyRef: { current: false },
    onlineCountFromWsRef: { current: false },
    pendingUserEventsRef: { current: [] },
    sentActionQueueRef: { current: [] },
    netWorkerPostMessage: vi.fn(),
    requestRender: vi.fn(),
    requestOverlayRedraw: vi.fn(),
    buildWsUrl: vi.fn(() => 'ws://localhost/ws'),
    addToast: vi.fn(),
    clearToasts: vi.fn(),
    pushNotification: vi.fn(() => 'notif-1'),
    markActionNotificationsRead: vi.fn(),
    reconcileJoinRequestNotifications: vi.fn(),
    closeActiveBrowserNotifs: vi.fn(),
    clearNotifications: vi.fn(),
    resetNotifOnMapRegenerated: vi.fn(),
    syncEndgameBoostAndNotify: vi.fn(),
    updateSeasonState: vi.fn(),
    applyFetchedUserProfile: vi.fn((me) => me),
    resetPrivateStateOnAuthLoss: vi.fn(),
    refreshMetadata: vi.fn(async () => {}),
    scheduleJitteredMetadataRefresh: vi.fn(),
    scheduleNotifReconnectFetch: vi.fn(),
    scheduleListFactions: vi.fn(),
    scheduleUserRefresh: vi.fn(),
    scheduleDiplomacyRefreshNow: vi.fn(),
    scheduleJitteredDiplomacyRefresh: vi.fn(),
    cancelPendingMetadataRefresh: vi.fn(),
    resetTimelapseOnLifecycleReset: vi.fn(),
    resetAutoPaintOnLifecycleReset: vi.fn(),
    resetCessionState: vi.fn(),
    clearSpawnPickAndDraft: vi.fn(),
    clearHoverAndSelectedCell: vi.fn(),
    clearHighlightedLogArea: vi.fn(),
    rejectAllBatchWaiters: vi.fn(),
    exitMultiSelectMode: vi.fn(),
    resetWsDisconnectState: vi.fn(),
    reallocateForBoardSize: vi.fn(),
    setUser: vi.fn(),
    setFactions: vi.fn(),
    setDiplomacy: vi.fn(),
    setSeason: vi.fn(),
    setNotifications: vi.fn(),
    setPinnedFactionId: vi.fn(),
    setPendingWar: vi.fn(),
    setPendingJoinFactionId: vi.fn(),
    setCessionPreview: vi.fn(),
    setCessionConfirm: vi.fn(),
    setFactionRefreshSeq: vi.fn(),
    setLogsLiveSignal: vi.fn(),
    setLogsResetSignal: vi.fn(),
    setOnlineUsersLiveSignal: vi.fn(),
    setOnlineUserCount: vi.fn(),
    ...overrides,
  };
}

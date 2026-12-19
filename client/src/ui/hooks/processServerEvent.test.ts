import { describe, expect, it, vi } from 'vitest';
import { applyAutoPaintSyncToUser, buildAutoPaintDraftFromUser } from '../../shared/autoPaint';
import { mergeServerNotifications } from '../../shared/notifications';
import { CessionProposalDetail, DiplomacyState, NotificationItem, SeasonStatus, UserProfile } from '../../shared/protocol';
import { filterDiplomacyWithoutFaction } from './serverEvent/helpers';
import { processServerEvent, ServerEventDeps } from './processServerEvent';

const { clearCellMetaCacheSpy } = vi.hoisted(() => ({
  clearCellMetaCacheSpy: vi.fn(),
}));

vi.mock('../HudSubcomponents', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../HudSubcomponents')>();
  return {
    ...actual,
    clearCellMetaCache: () => {
      clearCellMetaCacheSpy();
      actual.clearCellMetaCache();
    },
  };
});

function createMockUser(overrides?: Partial<UserProfile>): UserProfile {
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

function createMockSeason(overrides?: Partial<SeasonStatus>): SeasonStatus {
  return {
    season_id: 2,
    phase: 'active',
    tick_number: 5,
    next_tick_unix: 999999,
    board_width: 64, board_height: 64,
    ...overrides,
  } as SeasonStatus;
}

function createMockDiplomacy(): DiplomacyState {
  return {
    wars: [],
    ceasefire_proposals: [],
    truces: [],
    cession_proposals: [],
  };
}

function createMockDeps(overrides?: Partial<ServerEventDeps>): ServerEventDeps {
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

describe('processServerEvent', () => {
  it('独立後の /me で反映済みの AP 版を保持し、遅れた塗り通知を無視する', () => {
    const syncUserAp = vi.fn();
    const deps = createMockDeps({
      syncUserAp, lastServerApSyncVersionRef: { current: 0 },
      replayContextRef: { current: {
        seqOverride: 1, userFetchStartMs: 1000, diplomacyFetchStartMs: 1000, preReloadFactionId: 1,
      } },
      replayItemQueuedAtRef: { current: 900 },
    });
    processServerEvent({ type: 'ap_synced', ap: 100, ap_version: 7 }, deps);
    deps.replayContextRef.current = null;
    processServerEvent({ type: 'ap_synced', ap: 600, ap_version: 6 }, deps);
    expect(syncUserAp).not.toHaveBeenCalled();
    processServerEvent({ type: 'ap_synced', ap: 99, ap_version: 8 }, deps);
    expect(syncUserAp).toHaveBeenCalledExactlyOnceWith(99);
  });

  it('個別通知の欠落時だけ通知履歴の強制再取得を予約する', () => {
    const deps = createMockDeps();
    processServerEvent({ type: 'resync_required' }, deps);
    expect(deps.scheduleNotifReconnectFetch).not.toHaveBeenCalled();
    processServerEvent({ type: 'metadata_resync_required' }, deps);
    expect(deps.scheduleNotifReconnectFetch).toHaveBeenCalledTimes(1);
    expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(2);
  });

  it('logs モーダル表示中はログ関連イベントで live signal を増やし、reset/resync/online_users 系では増やさない', () => {
    const deps = createMockDeps({ modalRef: { current: 'logs' } });

    processServerEvent({ type: 'online_users', count: 12 }, deps);
    expect(deps.setLogsLiveSignal).toHaveBeenCalledTimes(0);
    expect(deps.setOnlineUserCount).toHaveBeenCalledWith(12);

    processServerEvent({ type: 'public_log_updated' }, deps);
    expect(deps.setLogsLiveSignal).toHaveBeenCalledTimes(1);

    processServerEvent({ type: 'resync_required' }, deps);
    expect(deps.setLogsLiveSignal).toHaveBeenCalledTimes(1);
    expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);

    processServerEvent({ type: 'ap_granted', ap: 80, mode: 'set' }, deps);
    expect(deps.setLogsLiveSignal).toHaveBeenCalledTimes(1);
    expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(2);
  });

  it('塗り応答後の付与通知で残高を巻き戻さず、取得中の旧APを無効にする', () => {
    const deps = createMockDeps();
    const user = deps.stateRef.current.user!;
    user.ap = 90;
    const version = deps.apVersionRef.current;
    processServerEvent({ type: 'ap_granted', ap: 100, mode: 'set' }, deps);
    expect(deps.stateRef.current.user?.ap).toBe(90);
    expect(deps.apVersionRef.current).toBe(version + 1);
    expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);
  });

  it('war_declared で保護期間解除と交戦ペアを即時反映し自己宣戦なら既読通知・即時外交同期を行う', () => {
    const deps = createMockDeps();
    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 1,
        defender_faction_id: 2,
        attacker_name: '自勢力',
        defender_name: '敵勢力',
        attacker_protection_broken: true,
        actor_user_id: 10,
      },
      deps
    );

    expect(deps.stateRef.current.factions[0].protection_remaining_ticks).toBe(0);
    expect(deps.diplomacyGenRef.current).toBe(1);
    expect(deps.stateRef.current.diplomacy.wars).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          faction_a: 1,
          faction_b: 2,
          attacker_faction_id: 1,
          defender_faction_id: 2,
        }),
      ])
    );
    expect(deps.setDiplomacy).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war',
      '開戦！',
      '「自勢力」が「敵勢力」へ宣戦布告しました（保護期間解除）',
      'war',
      { read: true, pushTarget: false }
    );
    expect(deps.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);
    expect(deps.scheduleJitteredDiplomacyRefresh).not.toHaveBeenCalled();
  });

  it('無関係な第三勢力間の war_declared でも交戦ペアを即時反映しジッター付き外交同期を使う', () => {
    const deps = createMockDeps();
    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 3,
        defender_faction_id: 2,
        attacker_name: '第三勢力',
        defender_name: '敵勢力',
        actor_user_id: 99,
      },
      deps
    );

    expect(deps.diplomacyGenRef.current).toBe(1);
    expect(deps.stateRef.current.diplomacy.wars).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          faction_a: 2,
          faction_b: 3,
          attacker_faction_id: 3,
          defender_faction_id: 2,
        }),
      ])
    );
    expect(deps.scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(1);
    expect(deps.scheduleDiplomacyRefreshNow).not.toHaveBeenCalled();
  });

  it('参加申請と方針変更による取り消しは同じ分類でも Push 対象が異なる', () => {
    const deps = createMockDeps();
    processServerEvent({ type: 'faction_join_request_created', faction_id: 1, user_id: 2, username: 'bob' }, deps);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'join_request', '参加申請', expect.any(String), 'success', expect.objectContaining({ pushTarget: true })
    );
    deps.stateRef.current.user = createMockUser({ faction_id: 0 });
    processServerEvent({ type: 'faction_join_request_invalidated', reason: 'policy_changed', faction_id: 1 }, deps);
    expect(deps.pushNotification).toHaveBeenLastCalledWith(
      'join_request', '参加申請取り消し', expect.any(String), 'info'
    );
  });

  it.each([true, false, undefined])('同じ戦況更新でも配信指定がある場合だけ Push 対象にする (%s)', push_target => {
    const deps = createMockDeps();
    processServerEvent({ type: 'campaign_notice', kind: 'ceasefire', message: '更新', push_target }, deps);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'ceasefire', '戦況更新', '更新', 'info', { pushTarget: push_target === true }
    );
  });

  it('個別停戦の失効時は受信勢力だけが提案元の通知を既読にする', () => {
    const deps = createMockDeps();
    const notice = { type: 'campaign_notice', kind: 'ceasefire', message: '停戦提案の自動失効' };
    processServerEvent(notice, deps);
    processServerEvent({ ...notice, expired_offer_from: 1, expired_offer_to: 2 }, deps);
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalled();
    processServerEvent({ ...notice, expired_offer_from: 2, expired_offer_to: 1 }, deps);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledTimes(1);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 2);
  });

  it('ceasefire_scheduled で承認後も交戦が続くことを通知する', () => {
    const deps = createMockDeps();
    processServerEvent({
      type: 'ceasefire_scheduled', from_faction_id: 2, to_faction_id: 1,
      from_faction_name: '青葉', to_faction_name: '自勢力', effective_in: 11,
    }, deps);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 2);
    expect(deps.pushNotification).toHaveBeenCalledWith('ceasefire', '停戦予定',
      expect.stringContaining('あと 11 Tick は交戦が続きます'), 'success', expect.anything());
    expect(deps.scheduleJitteredDiplomacyRefresh).toHaveBeenCalled();
  });

  it('ceasefire_scheduled で自己承諾フォールバック済みなら重複トーストを抑止し通知文言のみ更新する', () => {
    const deps = createMockDeps({
      recentSelfAcceptedCeasefireRef: {
        current: [
          {
            token: 1,
            fromFactionId: 2,
            toFactionId: 1,
            at: Date.now(),
            fallbackShown: true,
            fallbackNotifId: 'fb-1',
          },
        ],
      },
    });

    processServerEvent(
      {
        type: 'ceasefire_scheduled',
        from_faction_id: 2,
        to_faction_id: 1,
        from_faction_name: '青葉',
        to_faction_name: '自勢力',
        effective_in: 6,
      },
      deps
    );

    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 2);
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.setNotifications).toHaveBeenCalledTimes(1);
  });

  it('map_regenerated で全ライフサイクルリセット・WS再接続・盤面再確保を実行する', () => {
    const deps = createMockDeps({ modalRef: { current: 'logs' } });
    processServerEvent(
      {
        type: 'map_regenerated',
        board_width: 128, board_height: 128,
        season_id: 9,
        phase: 'preparation',
      },
      deps
    );

    expect(deps.resetTimelapseOnLifecycleReset).toHaveBeenCalledTimes(1);
    expect(deps.cancelPendingMetadataRefresh).toHaveBeenCalledTimes(1);
    expect(deps.resetAutoPaintOnLifecycleReset).toHaveBeenCalledTimes(1);
    expect(deps.resetCessionState).toHaveBeenCalledTimes(1);
    expect(deps.resetNotifOnMapRegenerated).toHaveBeenCalledTimes(1);
    expect(deps.reallocateForBoardSize).toHaveBeenCalledWith(128, 128);
    expect(deps.netWorkerPostMessage).toHaveBeenCalledWith({
      type: 'reconnect',
      wsUrl: 'ws://localhost/ws',
      wsGen: 2,
    });
    expect(deps.knownPhaseRef.current).toBe('preparation');
    expect(deps.knownSeasonIdRef.current).toBe(9);
    expect(deps.stateRef.current.factions).toEqual([]);
    expect(deps.stateRef.current.season.tick_number).toBe(0);
    expect(deps.stateRef.current.season.board_width).toBe(128);
    expect(deps.setFactions).toHaveBeenCalledWith([]);
    expect(deps.setLogsResetSignal).toHaveBeenCalledTimes(1);
    expect(deps.setLogsLiveSignal).not.toHaveBeenCalled();
  });

  it('割譲・離脱・滅亡イベント通知文言がサーバー永続化文言と一致し mergeServerNotifications で重複排除される', () => {
    const createdNotifs: NotificationItem[] = [];
    const nowIso = new Date().toISOString();
    const deps = createMockDeps({
      pushNotification: vi.fn((kind, title, message, _toastKind, opts) => {
        const id = `loc-${createdNotifs.length + 1}`;
        createdNotifs.push({
          id,
          kind,
          title,
          message,
          createdAt: nowIso,
          read: false,
          ...(opts?.actionKind ? { actionKind: opts.actionKind } : {}),
          ...(opts?.actionTargetId !== undefined ? { actionTargetId: opts.actionTargetId } : {}),
        });
        return id;
      }),
    });

    // 1. 割譲提案 (partial・1000マス・中核2マス)
    deps.stateRef.current.user = createMockUser({ id: 20, faction_id: 2 });
    processServerEvent(
      {
        type: 'cession_proposed',
        id: 101,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '赤国',
        to_faction_name: '自勢力',
        mode: 'partial',
        cell_count: 1000,
        core_count: 2,
        actor_user_id: 10,
      },
      deps
    );
    // 2. 併合成立（移籍者本人でも共通サーバー文言と一致すること）
    processServerEvent(
      {
        type: 'cession_accepted',
        proposal_id: 102,
        from_faction_id: 2,
        to_faction_id: 3,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        mode: 'all',
        is_annexation: true,
        ceded_cells: 1500,
        ceded_cores: 3,
        transferred_members: 4,
        transferred_member_uids: [20],
        actor_user_id: 30,
      },
      deps
    );
    // 3. 分離独立・開戦（元勢力メンバーには addToast 二重発火せず pushNotification のみ）
    deps.stateRef.current.user = createMockUser({ id: 20, faction_id: 1 });
    processServerEvent(
      {
        type: 'faction_seceded',
        leader_user_id: 11,
        leader_name: 'bob',
        origin_faction_id: 1,
        origin_faction_name: '自勢力',
        name: '独立国',
        origin_extinct: false,
      },
      deps
    );
    expect(deps.addToast).not.toHaveBeenCalled();

    // 4. 分離独立起因の自勢力滅亡
    processServerEvent(
      {
        type: 'faction_extinct',
        faction_id: 1,
        faction_name: '自勢力',
        reason: 'no_core',
        seceded_by_username: 'bob',
        seceded_faction_name: '独立国',
      },
      deps
    );

    expect(createdNotifs).toHaveLength(4);
    const { merged } = mergeServerNotifications(createdNotifs, [
      {
        id: 1,
        kind: 'cession',
        title: '割譲提案',
        message: '「赤国」から領土 1000 マスの割譲提案が届いています',
        action_kind: 'cession_offer',
        action_target_id: 101,
        read: false,
        created_at: nowIso,
      },
      {
        id: 2,
        kind: 'cession',
        title: '併合成立',
        message: '「青国」が「自勢力」の領土（1500 マス）を割譲により併合し、メンバー 4 人が移籍しました',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: nowIso,
      },
      {
        id: 3,
        kind: 'war',
        title: '分離独立・開戦！',
        message: 'bob が「独立国」として分離独立し、自勢力「自勢力」と開戦しました',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: nowIso,
      },
      {
        id: 4,
        kind: 'faction',
        title: '自勢力滅亡',
        message: 'bob が「独立国」として分離独立したため、自勢力「自勢力」は滅亡（解散）しました',
        action_kind: null,
        action_target_id: null,
        read: false,
        created_at: nowIso,
      },
    ]);
    expect(merged).toHaveLength(4);
    expect(merged.every((n) => n.serverId !== undefined)).toBe(true);
  });

  it('faction_permissions_updated と faction_settings_updated で役職・勢力方針権限を即時反映し喪失通知を既読化する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({
      id: 20,
      faction_id: 1,
      faction_allow_auto_paint: true,
      faction_allow_member_declare_war: false,
      faction_allow_member_recolor: true,
      permissions: {
        is_leader: false,
        is_vice_leader: false,
        can_declare_war: false,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: true,
      },
    });

    // 1. 勢力方針変更（メンバーの開戦を許可）
    processServerEvent(
      {
        type: 'faction_settings_updated',
        faction_id: 1,
        faction_name: '自勢力',
        allow_auto_paint_changed: false,
        allow_auto_paint: true,
        allow_member_declare_war_changed: true,
        allow_member_declare_war: true,
        allow_member_recolor_changed: false,
        allow_member_recolor: true,
        actor_user_id: 10,
      },
      deps
    );
    expect(deps.stateRef.current.user?.permissions.can_declare_war).toBe(true);
    expect(deps.stateRef.current.user?.permissions.can_ceasefire).toBe(false);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'faction',
      '勢力設定変更',
      '勢力「自勢力」の設定が変更されました（メンバーの開戦を許可）',
      'info'
    );

    // 2. 副主任命 -> 全実効権限 ON
    processServerEvent(
      {
        type: 'faction_permissions_updated',
        faction_id: 1,
        faction_name: '自勢力',
        user_id: 20,
        is_vice_leader: true,
        can_declare_war: true,
        can_ceasefire: true,
        can_manage_members: true,
        can_recolor: true,
      },
      deps
    );
    expect(deps.stateRef.current.user?.permissions.is_vice_leader).toBe(true);
    expect(deps.stateRef.current.user?.permissions.can_ceasefire).toBe(true);
    expect(deps.stateRef.current.user?.permissions.can_manage_members).toBe(true);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'faction',
      '役職変更',
      '勢力「自勢力」の副主に任命されました',
      'info',
      { pushTarget: true }
    );

    // 3. 副主解任 -> 勢力方針（開戦のみ許可）へフォールバックし、管理・停戦・割譲通知が既読化される
    processServerEvent(
      {
        type: 'faction_permissions_updated',
        faction_id: 1,
        faction_name: '自勢力',
        user_id: 20,
        is_vice_leader: false,
        can_declare_war: true,
        can_ceasefire: false,
        can_manage_members: false,
        can_recolor: true,
      },
      deps
    );
    expect(deps.stateRef.current.user?.permissions.is_vice_leader).toBe(false);
    expect(deps.stateRef.current.user?.permissions.can_declare_war).toBe(true);
    expect(deps.stateRef.current.user?.permissions.can_ceasefire).toBe(false);
    expect(deps.stateRef.current.user?.permissions.can_manage_members).toBe(false);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('join_request');
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer');
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer');
  });

  it('core_attacked は座標を省いた文言と highlightCells で pushNotification を呼ぶ（単発・複数）', () => {
    const deps = createMockDeps();

    // 1. 単一マス（cells あり）
    processServerEvent(
      {
        type: 'core_attacked',
        defender_faction_id: 1,
        attacker_faction_id: 2,
        attacker_name: '赤帝国',
        x: 12,
        y: 34,
        cells: [[12, 34]],
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenNthCalledWith(
      1,
      'war',
      '侵略された！',
      '「赤帝国」に領土を奪われました！',
      'war',
      { pushTarget: true, highlightCells: [[12, 34]] }
    );

    // 2. 複数マス
    processServerEvent(
      {
        type: 'core_attacked',
        defender_faction_id: 1,
        attacker_faction_id: 2,
        attacker_name: '赤帝国',
        x: 12,
        y: 34,
        cells: [
          [12, 34],
          [13, 34],
        ],
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenNthCalledWith(
      2,
      'war',
      '侵略された！',
      '「赤帝国」に領土を 2 マス奪われました！',
      'war',
      {
        pushTarget: true,
        highlightCells: [
          [12, 34],
          [13, 34],
        ],
      }
    );

    // 3. cells がない場合は座標を付けない
    processServerEvent(
      {
        type: 'core_attacked',
        defender_faction_id: 1,
        attacker_faction_id: 2,
        attacker_name: '青王国',
        x: 5,
        y: 6,
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenNthCalledWith(
      3,
      'war',
      '侵略された！',
      '「青王国」に領土を奪われました！',
      'war',
      { pushTarget: true, highlightCells: undefined }
    );

    // 4. captured_count がハイライト座標数を上回る場合は総奪取数を本文へ表示する
    processServerEvent(
      {
        type: 'core_attacked',
        defender_faction_id: 1,
        attacker_faction_id: 2,
        attacker_name: '赤帝国',
        x: 12,
        y: 34,
        cells: [
          [12, 34],
          [13, 34],
        ],
        captured_count: 620,
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenNthCalledWith(
      4,
      'war',
      '侵略された！',
      '「赤帝国」に領土を 620 マス奪われました！',
      'war',
      {
        pushTarget: true,
        highlightCells: [
          [12, 34],
          [13, 34],
        ],
      }
    );
  });

  it('online モーダル表示中は接続人数・勢力変動イベントで onlineUsersLiveSignal を増やし、別モーダルでは増やさない', () => {
    const onlineDeps = createMockDeps({ modalRef: { current: 'online' } });

    processServerEvent({ type: 'online_users', count: 5 }, onlineDeps);
    processServerEvent(
      { type: 'faction_member_joined', faction_id: 2, user_id: 99, username: 'newcomer' },
      onlineDeps
    );
    processServerEvent(
      { type: 'faction_created', faction: { id: 3, name: '新勢力', color_id: 1, leader_user_id: 99, leader_name: 'newcomer', member_count: 1, territory_count: 1, core_count: 1, total_layers: 1, policy: 'open' } },
      onlineDeps
    );
    processServerEvent({ type: 'notifications_read' }, onlineDeps);
    expect(onlineDeps.setOnlineUsersLiveSignal).toHaveBeenCalledTimes(3);
    expect(onlineDeps.setOnlineUserCount).toHaveBeenCalledWith(5);

    const otherDeps = createMockDeps({ modalRef: { current: 'logs' } });
    processServerEvent({ type: 'online_users', count: 6 }, otherDeps);
    processServerEvent(
      { type: 'faction_member_joined', faction_id: 2, user_id: 99, username: 'newcomer' },
      otherDeps
    );
    expect(otherDeps.setOnlineUsersLiveSignal).not.toHaveBeenCalled();
  });

  it('auto_paint_updated は他端末からの変更を即時反映し、編集中のみ下書きを保護して通知する', () => {
    const syncPayload = {
      type: 'auto_paint_updated',
      auto_paint_enabled: true,
      auto_paint_pct: 75,
      auto_paint_ap_mode: 'reserve',
      auto_paint_reserve_ap: 30,
      auto_paint_mode: 'targeted',
      auto_paint_target_layers: 3,
      auto_paint_targets: { rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], cells: [] },
      auto_paint_strategy: 'default',
      auto_paint_strategy_faction_id: 0,
      source_client_id: 'device-b',
    };

    const makeSyncSpy = (deps: ServerEventDeps) =>
      vi.fn((payload: unknown) => {
        const cur = deps.stateRef.current.user;
        if (!cur) return null;
        const next = applyAutoPaintSyncToUser(cur, payload);
        if (next) {
          deps.stateRef.current = { ...deps.stateRef.current, user: next };
        }
        return next;
      });

    // 1. 未編集時の他端末更新 -> syncUserAutoPaint が呼ばれトーストは出ない
    const depsClean = createMockDeps({
      clientInstanceIdRef: { current: 'device-a' },
      autoPaintEditActiveRef: { current: false },
      autoPaintDraftRef: { current: null },
      autoPaintModalDirtyRef: { current: false },
      clearAutoPaintDraft: vi.fn(),
    });
    const syncClean = makeSyncSpy(depsClean);
    depsClean.syncUserAutoPaint = syncClean;
    processServerEvent(syncPayload, depsClean);
    expect(syncClean).toHaveBeenCalledTimes(1);
    expect(depsClean.addToast).not.toHaveBeenCalled();

    // 2. 自端末エコー（source_client_id 一致）-> 編集中でも競合トーストを出さない
    const depsSelf = createMockDeps({
      clientInstanceIdRef: { current: 'device-b' },
      modalRef: { current: 'autopaint' },
      autoPaintEditActiveRef: { current: true },
      autoPaintModalDirtyRef: { current: true },
    });
    const syncSelf = makeSyncSpy(depsSelf);
    depsSelf.syncUserAutoPaint = syncSelf;
    processServerEvent(syncPayload, depsSelf);
    expect(syncSelf).toHaveBeenCalledTimes(1);
    expect(depsSelf.addToast).not.toHaveBeenCalled();

    // 3. マップ範囲エディタ編集中 / 下書き保持中 / モーダル未保存編集中 -> 保護しつつ通知トースト
    for (const caseOverrides of [
      { autoPaintEditActiveRef: { current: true } },
      {
        autoPaintDraftRef: {
          current: buildAutoPaintDraftFromUser(createMockUser({ auto_paint_pct: 25 })),
        },
      },
      { modalRef: { current: 'autopaint' }, autoPaintModalDirtyRef: { current: true } },
    ]) {
      const depsBusy = createMockDeps({
        clientInstanceIdRef: { current: 'device-a' },
        autoPaintEditActiveRef: { current: false },
        autoPaintDraftRef: { current: null },
        autoPaintModalDirtyRef: { current: false },
        ...caseOverrides,
      });
      const syncBusy = makeSyncSpy(depsBusy);
      depsBusy.syncUserAutoPaint = syncBusy;
      processServerEvent(syncPayload, depsBusy);
      expect(syncBusy).toHaveBeenCalledTimes(1);
      expect(depsBusy.addToast).toHaveBeenCalledWith(
        '他の端末で自動塗り設定が変更されました（現在の編集内容は保持しています）',
        'info'
      );
    }

    // 4. 他端末変更が保持中の下書きと完全一致した場合 -> 下書き自動解除・トーストなし
    const depsMatchedDraft = createMockDeps({
      clientInstanceIdRef: { current: 'device-a' },
      autoPaintEditActiveRef: { current: false },
      autoPaintDraftRef: {
        current: {
          enabled: true,
          pct: 75,
          ap_mode: 'reserve',
          reserve_ap: 30,
          mode: 'targeted',
          target_layers: 3,
          targets: { rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], cells: [] },
          strategy: 'default',
          strategy_faction_id: 0,
        },
      },
      clearAutoPaintDraft: vi.fn(),
    });
    const syncMatched = makeSyncSpy(depsMatchedDraft);
    depsMatchedDraft.syncUserAutoPaint = syncMatched;
    processServerEvent(syncPayload, depsMatchedDraft);
    expect(depsMatchedDraft.clearAutoPaintDraft).toHaveBeenCalledTimes(1);
    expect(depsMatchedDraft.addToast).not.toHaveBeenCalled();

    // 4b. 未編集のまま残留していた下書き（変更前のユーザー設定と一致）も自動解除され、誤報トーストを出さない
    const depsStaleCleanDraft = createMockDeps({
      clientInstanceIdRef: { current: 'device-a' },
      autoPaintEditActiveRef: { current: false },
      clearAutoPaintDraft: vi.fn(),
    });
    depsStaleCleanDraft.autoPaintDraftRef = {
      current: buildAutoPaintDraftFromUser(depsStaleCleanDraft.stateRef.current.user),
    };
    const syncStaleClean = makeSyncSpy(depsStaleCleanDraft);
    depsStaleCleanDraft.syncUserAutoPaint = syncStaleClean;
    processServerEvent(syncPayload, depsStaleCleanDraft);
    expect(depsStaleCleanDraft.clearAutoPaintDraft).toHaveBeenCalledTimes(1);
    expect(depsStaleCleanDraft.addToast).not.toHaveBeenCalled();

    // 5. 初期ロード時の古いリプレイイベントはスキップされる
    const depsReplay = createMockDeps({
      clientInstanceIdRef: { current: 'device-a' },
      replayContextRef: {
        current: {
          seqOverride: 1,
          userFetchStartMs: 2000,
          diplomacyFetchStartMs: 2000,
          preReloadFactionId: 1,
        },
      },
      replayItemQueuedAtRef: { current: 1500 },
    });
    const syncReplay = makeSyncSpy(depsReplay);
    depsReplay.syncUserAutoPaint = syncReplay;
    processServerEvent(syncPayload, depsReplay);
    expect(syncReplay).not.toHaveBeenCalled();
  });

  it('割譲要求 (direction=request) の proposed / rejected / cancelled イベントを正しく通知・既読化する', () => {
    const deps = createMockDeps();
    // 自勢力(from_faction_id=1) へ相手(to_faction_id=2) から併合要求が届いた場合
    deps.stateRef.current.user = createMockUser({ id: 10, faction_id: 1 });
    processServerEvent(
      {
        type: 'cession_proposed',
        id: 201,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'all',
        cell_count: 50,
        core_count: 2,
        actor_user_id: 20,
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'cession',
      '割譲要求（併合）',
      '「青国」から全領土 50 マスの割譲（併合）要求が届いています',
      'info',
      { pushTarget: true, actionKind: 'cession_offer', actionTargetId: 201 }
    );

    // 却下・取り下げ時も direction='request' に応じたタイトル・文言と既読化を行う
    processServerEvent(
      {
        type: 'cession_rejected',
        proposal_id: 201,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'all',
        actor_user_id: 99,
      },
      deps
    );
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 201);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'cession',
      '割譲要求却下',
      '「自勢力」が「青国」からの割譲要求を却下しました',
      'info',
      { pushTarget: true }
    );

    processServerEvent(
      {
        type: 'cession_cancelled',
        proposal_id: 202,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        actor_user_id: 20,
      },
      deps
    );
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 202);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'cession',
      '割譲要求取り下げ',
      '「青国」が「自勢力」への割譲要求を取り下げました',
      'info',
      { pushTarget: false }
    );
  });

  it('cession_cancelled (auto_cancelled) は提案欄から即座に除去し、両勢力の権限持ち（主・副主）のみに通知する', () => {
    const proposal = {
      id: 250,
      from_faction_id: 1,
      to_faction_id: 2,
      direction: 'offer' as const,
      mode: 'partial' as const,
      cell_count: 2,
      core_count: 0,
      bbox: [10, 10, 11, 10] as [number, number, number, number],
      created_at: '2026-01-01T00:00:00Z',
    };
    const otherProposal = { ...proposal, id: 251, to_faction_id: 3 };
    const autoCancelEvent = {
      type: 'cession_cancelled',
      proposal_id: 250,
      from_faction_id: 1,
      to_faction_id: 2,
      from_faction_name: '自勢力',
      to_faction_name: '青国',
      direction: 'offer',
      mode: 'partial',
      expired: true,
      auto_cancelled: true,
      reason: 'all_territory_lost',
    };

    // 1. 権限持ち（副主）: 提案欄から即時除去 + 通知あり
    const viceDeps = createMockDeps();
    viceDeps.stateRef.current.user = createMockUser({
      id: 11,
      faction_id: 2,
      permissions: {
        is_leader: false,
        is_vice_leader: true,
        can_manage_members: true,
        can_declare_war: true,
        can_ceasefire: true,
        can_recolor: true,
      },
    });
    viceDeps.stateRef.current.diplomacy = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      cession_proposals: [proposal, otherProposal],
    };

    processServerEvent(autoCancelEvent, viceDeps);

    expect(viceDeps.stateRef.current.diplomacy.cession_proposals?.map((p) => p.id)).toEqual([251]);
    expect(viceDeps.diplomacyGenRef.current).toBe(1);
    expect(viceDeps.setDiplomacy).toHaveBeenCalledTimes(1);
    const updater = (viceDeps.setDiplomacy as ReturnType<typeof vi.fn>).mock.calls[0][0] as (
      prev: DiplomacyState
    ) => DiplomacyState;
    expect(
      updater({
        wars: [],
        ceasefire_proposals: [],
        truces: [],
        cession_proposals: [proposal, otherProposal],
      }).cession_proposals?.map((p) => p.id)
    ).toEqual([251]);
    expect(viceDeps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 250);
    expect(viceDeps.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);
    expect(viceDeps.pushNotification).toHaveBeenCalledWith(
      'cession',
      '割譲提案自動解消',
      '「自勢力」から「青国」への領土割譲提案は対象領土がすべて失われたため自動解消されました',
      'info',
      { pushTarget: true }
    );

    // 2. 一般メンバー: 提案欄から即時除去は行うが通知は出さない
    const memberDeps = createMockDeps();
    memberDeps.stateRef.current.user = createMockUser({
      id: 12,
      faction_id: 1,
      permissions: {
        is_leader: false,
        is_vice_leader: false,
        can_manage_members: false,
        can_declare_war: false,
        can_ceasefire: false,
        can_recolor: false,
      },
    });
    memberDeps.stateRef.current.diplomacy = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      cession_proposals: [proposal],
    };

    processServerEvent(autoCancelEvent, memberDeps);

    expect(memberDeps.stateRef.current.diplomacy.cession_proposals).toEqual([]);
    expect(memberDeps.diplomacyGenRef.current).toBe(1);
    expect(memberDeps.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);
    expect(memberDeps.pushNotification).not.toHaveBeenCalled();
  });

  it('cession_proposed リプレイ時は解決済み要求をスキップし、未解決要求には seqOverride を付与する', () => {
    const baseUser = createMockUser({ id: 10, faction_id: 1 });
    // 1. 解決済み（diplomacy.cession_proposals に存在しない）リプレイイベントはスキップされる
    const staleDeps = createMockDeps({
      replayContextRef: {
        current: {
          seqOverride: 3,
          userFetchStartMs: 2000,
          diplomacyFetchStartMs: 2000,
          preReloadFactionId: 1,
        },
      },
      replayItemQueuedAtRef: { current: 1500 },
    });
    staleDeps.stateRef.current.user = baseUser;
    processServerEvent(
      {
        type: 'cession_proposed',
        id: 301,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        cell_count: 4,
        core_count: 0,
        actor_user_id: 20,
      },
      staleDeps
    );
    expect(staleDeps.pushNotification).not.toHaveBeenCalled();

    // 2. 未解決（diplomacy.cession_proposals に存在する）リプレイイベントは seqOverride 付きで通知される
    const activeDeps = createMockDeps({
      replayContextRef: {
        current: {
          seqOverride: 5,
          userFetchStartMs: 2000,
          diplomacyFetchStartMs: 2000,
          preReloadFactionId: 1,
        },
      },
      replayItemQueuedAtRef: { current: 1500 },
    });
    activeDeps.stateRef.current.user = baseUser;
    activeDeps.stateRef.current.diplomacy.cession_proposals = [
      {
        id: 302,
        from_faction_id: 1,
        to_faction_id: 2,
        direction: 'request',
        mode: 'partial',
        cell_count: 4,
        core_count: 0,
        bbox: null,
        created_at: '2026-12-05T00:00:00Z',
      },
    ];
    processServerEvent(
      {
        type: 'cession_proposed',
        id: 302,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        cell_count: 4,
        core_count: 0,
        actor_user_id: 20,
      },
      activeDeps
    );
    expect(activeDeps.pushNotification).toHaveBeenCalledWith(
      'cession',
      '割譲要求',
      '「青国」から領土 4 マスの割譲要求が届いています',
      'info',
      { pushTarget: true, seqOverride: 5, actionKind: 'cession_offer', actionTargetId: 302 }
    );
  });

  it('cession_rejected / cession_cancelled / 部分 cession_accepted 時にプレビューRefと確認モーダルをクリアする', () => {
    const previewStub = (id: number): CessionProposalDetail => ({
      id,
      confirmation_token: 'preview',
      from_faction_id: 1,
      to_faction_id: 2,
      direction: 'request',
      mode: 'partial',
      proposed_cell_count: 3,
      proposed_core_count: 0,
      active_spans: [[1, 1, 3]],
      lost_spans: [],
      active_cell_count: 3,
      active_core_count: 0,
      lost_cell_count: 0,
      from_total_territory: 10,
      from_total_cores: 1,
      member_count: 1,
      would_lose_all_on_partial: false,
      would_lose_all_cores_on_partial: false,
      not_adjacent_to_target: false,
      bbox: [1, 1, 3, 1],
      created_at: '2026-12-05T00:00:00Z',
    });

    const deps = createMockDeps();
    deps.invalidateCessionProposal = vi.fn();
    deps.stateRef.current.user = createMockUser({ id: 10, faction_id: 1 });

    // 1. cession_rejected -> cessionPreviewRef.current = null かつ setCessionConfirm で該当 proposalId をクリア
    deps.cessionPreviewRef.current = { ...previewStub(401) };
    processServerEvent(
      {
        type: 'cession_rejected',
        proposal_id: 401,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        actor_user_id: 10,
      },
      deps
    );
    expect(deps.invalidateCessionProposal).toHaveBeenCalledWith(401);
    expect(deps.cessionPreviewRef.current).toBeNull();
    expect(deps.setCessionPreview).toHaveBeenCalledWith(null);
    const rejUpdater = (deps.setCessionConfirm as ReturnType<typeof vi.fn>).mock.calls[0][0] as (
      prev: unknown
    ) => unknown;
    expect(
      rejUpdater({
        kind: 'accept',
        direction: 'request',
        proposalId: 401,
        fromFactionId: 1,
        toFactionId: 2,
        mode: 'partial',
        cellCount: 3,
        coreCount: 0,
        memberCount: 1,
      })
    ).toBeNull();
    expect(
      rejUpdater({
        kind: 'reject',
        direction: 'request',
        proposalId: 401,
        fromFactionId: 1,
        toFactionId: 2,
        mode: 'partial',
        cellCount: 3,
        coreCount: 0,
        memberCount: 1,
        isExpired: false,
      })
    ).toBeNull();
    expect(
      rejUpdater({
        kind: 'accept',
        direction: 'request',
        proposalId: 999,
        fromFactionId: 1,
        toFactionId: 2,
        mode: 'partial',
        cellCount: 3,
        coreCount: 0,
        memberCount: 1,
      })
    ).not.toBeNull();
    expect(
      rejUpdater({
        kind: 'reject',
        direction: 'request',
        proposalId: 999,
        fromFactionId: 1,
        toFactionId: 2,
        mode: 'partial',
        cellCount: 3,
        coreCount: 0,
        memberCount: 1,
        isExpired: false,
      })
    ).not.toBeNull();

    // 2. cession_cancelled -> cessionPreviewRef.current = null かつ setCessionConfirm で該当 proposalId をクリア
    deps.cessionPreviewRef.current = { ...previewStub(402) };
    processServerEvent(
      {
        type: 'cession_cancelled',
        proposal_id: 402,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        actor_user_id: 20,
      },
      deps
    );
    expect(deps.cessionPreviewRef.current).toBeNull();

    // 3. 部分 cession_accepted -> 該当 proposalId の確認モーダルをクリア
    deps.cessionPreviewRef.current = { ...previewStub(403) };
    processServerEvent(
      {
        type: 'cession_accepted',
        proposal_id: 403,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '自勢力',
        to_faction_name: '青国',
        direction: 'request',
        mode: 'partial',
        is_annexation: false,
        ceded_cells: 3,
        ceded_cores: 0,
        transferred_members: 0,
        transferred_member_uids: [],
        actor_user_id: 10,
      },
      deps
    );
    expect(deps.cessionPreviewRef.current).toBeNull();
    const accUpdater = (deps.setCessionConfirm as ReturnType<typeof vi.fn>).mock.calls[2][0] as (
      prev: unknown
    ) => unknown;
    expect(
      accUpdater({
        kind: 'accept',
        direction: 'request',
        proposalId: 403,
        fromFactionId: 1,
        toFactionId: 2,
        mode: 'partial',
        cellCount: 3,
        coreCount: 0,
        memberCount: 1,
      })
    ).toBeNull();
  });

  it('脱退・追放・painters_cleared 付き faction_updated でセルメタキャッシュを即時無効化する', () => {
    const deps = createMockDeps();
    clearCellMetaCacheSpy.mockClear();

    processServerEvent(
      {
        type: 'faction_member_left',
        faction_id: 1,
        faction_name: '自勢力',
        user_id: 20,
        username: 'bob',
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(1);

    processServerEvent(
      {
        type: 'faction_member_kicked',
        faction_id: 1,
        faction_name: '自勢力',
        user_id: 21,
        username: 'carol',
        actor_user_id: 10,
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(2);

    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        painters_cleared: false,
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(2);

    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        painters_cleared: true,
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(3);
  });

  it('加盟申請の更新では開戦確認と盤面キャッシュを維持し、加盟成立で失効させる', () => {
    const deps = createMockDeps();
    clearCellMetaCacheSpy.mockClear();
    processServerEvent({ type: 'alliance_requests_changed' }, deps);
    expect(deps.scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(1);
    expect(deps.setPendingWar).not.toHaveBeenCalled();
    expect(clearCellMetaCacheSpy).not.toHaveBeenCalled();
    processServerEvent({ type: 'alliance_changed' }, deps);
    expect(deps.setPendingWar).toHaveBeenCalledWith(null);
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(1);
  });

  it('同盟・戦況変更と停戦満了でセル情報を再取得し、ログ画面を更新する', () => {
    const deps = createMockDeps();
    deps.modalRef.current = 'logs';
    clearCellMetaCacheSpy.mockClear();
    for (const type of ['alliance_changed', 'campaign_changed', 'truce_expired']) {
      processServerEvent({ type }, deps);
    }
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(3);
    expect(deps.setLogsLiveSignal).toHaveBeenCalledTimes(3);
  });

  it('最後の加盟勢力が滅亡すると招待と終了した戦争が消える', () => {
    const next = filterDiplomacyWithoutFaction({
      wars: [{ war_id: 7, faction_a: 1, faction_b: 2, started_at: '' }],
      truces: [], ceasefire_proposals: [],
      alliances: [{ id: 4, name: 'X', color_id: 1, members: [1] }],
      alliance_invites: [{ id: 1, alliance_id: 4, faction_id: 3 }],
      campaigns: [{ id: 7, attacker: 1, defender: 2, attack_name: 'X', defense_name: null,
        started_at: '', members: [], offers: [], waiting: [] }],
    }, 1);
    expect(next.campaigns).toEqual([]);
    expect(next.alliance_invites).toEqual([]);
  });

  it('hourly_tick・開戦・停戦・ルール変更でセルメタキャッシュを無効化し、包囲陥落数をトースト表示する', () => {
    const deps = createMockDeps();
    clearCellMetaCacheSpy.mockClear();

    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 12,
        promoted_cores: 2,
        expired_old_cores: 0,
        encircled_captures: 4,
        ap_refilled: true,
        tick_interval_minutes: 30,
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'info', '定期Tick', '(#12): AP配布・中核昇格 2マス・包囲陥落 4マス', 'success',
      expect.objectContaining({ localOnly: true, read: true, periodic: true })
    );

    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 1,
        defender_faction_id: 2,
        attacker_name: 'A',
        defender_name: 'B',
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(2);

    processServerEvent(
      {
        type: 'ceasefire_scheduled',
        effective_in: 6,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: 'A',
        to_faction_name: 'B',
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(3);

    processServerEvent(
      {
        type: 'rules_config_updated',
        game_rules: { encirclement_capture_ticks: 3 },
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(4);
  });

  it('rules_config_updated で encirclement_capture_ticks 変更時にインスペクト・一括計画を再計算し、0化時は包囲マップも再同期する', () => {
    const refreshEncirclementTicks = vi.fn();
    const refreshActiveInspect = vi.fn();
    const scheduleMultiSelectPlan = vi.fn();
    const deps = createMockDeps({
      refreshEncirclementTicks,
      refreshActiveInspect,
      scheduleMultiSelectPlan,
    });

    // 5 -> 3 へ変更: インスペクトと一括計画は即時再計算、包囲マップ再取得は不要
    processServerEvent(
      {
        type: 'rules_config_updated',
        game_rules: { encirclement_capture_ticks: 3 },
      },
      deps
    );
    expect(refreshActiveInspect).toHaveBeenCalledTimes(1);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(1);
    expect(refreshEncirclementTicks).not.toHaveBeenCalled();

    // 3 -> 0（無効化）へ変更: 包囲マップも再同期する
    processServerEvent(
      {
        type: 'rules_config_updated',
        game_rules: { encirclement_capture_ticks: 0 },
      },
      deps
    );
    expect(refreshActiveInspect).toHaveBeenCalledTimes(2);
    expect(scheduleMultiSelectPlan).toHaveBeenCalledTimes(2);
    expect(refreshEncirclementTicks).toHaveBeenCalledTimes(1);
  });

  it('rules_config_updated で分離独立の持ち出し率変更を受信したら勢力詳細・見積もりを再取得する', () => {
    const setFactionRefreshSeq = vi.fn();
    const deps = createMockDeps({
      setFactionRefreshSeq,
    });
    deps.stateRef.current.season.game_rules = {
      ...deps.stateRef.current.season.game_rules,
      secession_ap_cost: 100,
      secession_territory_min_pct: 75,
      secession_territory_max_pct: 75,
    } as typeof deps.stateRef.current.season.game_rules;

    processServerEvent(
      {
        type: 'rules_config_updated',
        game_rules: {
          secession_ap_cost: 100,
          secession_territory_min_pct: 25,
          secession_territory_max_pct: 25,
        },
      },
      deps
    );

    expect(setFactionRefreshSeq).toHaveBeenCalledTimes(1);
  });

  it('metadata_resync_required で開いている勢力詳細の更新番号を進める', () => {
    const setFactionRefreshSeq = vi.fn();
    const deps = createMockDeps({ setFactionRefreshSeq });
    processServerEvent({ type: 'metadata_resync_required' }, deps);
    expect(setFactionRefreshSeq).toHaveBeenCalledTimes(1);
    expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);
    expect(deps.scheduleNotifReconnectFetch).toHaveBeenCalledTimes(1);
  });

  it('renamed_by_leader 付き faction_updated で勢力名を即時反映し、他メンバーへ通知しログを更新する', () => {
    const memberDeps = createMockDeps({
      modalRef: { current: 'logs' },
      stateRef: {
        current: {
          boardWidth: 64, boardHeight: 64,
          user: createMockUser({
            id: 20,
            username: 'bob',
            faction_id: 1,
            permissions: {
              is_leader: false,
              is_vice_leader: false,
              can_declare_war: false,
              can_ceasefire: false,
              can_manage_members: false,
              can_recolor: false,
            },
          }),
          factions: [
            {
              id: 1,
              name: '旧勢力',
              color_id: 2,
              territory_count: 10,
              core_count: 1,
              member_count: 2,
              join_policy: 0,
              protection_remaining_ticks: 0,
            } as never,
          ],
          diplomacy: createMockDiplomacy(),
          season: createMockSeason(),
        },
      },
    });

    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        name: '新勢力',
        old_name: '旧勢力',
        renamed_by_leader: true,
        actor_user_id: 10,
      },
      memberDeps
    );

    expect(memberDeps.setFactions).toHaveBeenCalledTimes(1);
    const updater = (memberDeps.setFactions as ReturnType<typeof vi.fn>).mock.calls[0][0] as (
      prev: Array<{ id: number; name: string }>
    ) => Array<{ id: number; name: string }>;
    const updatedList = updater([{ id: 1, name: '旧勢力' }]);
    expect(updatedList[0].name).toBe('新勢力');
    expect(memberDeps.pushNotification).toHaveBeenCalledWith(
      'faction',
      '勢力名変更',
      '勢力主により所属勢力名が「旧勢力」から「新勢力」に変更されました',
      'info',
      { pushTarget: false }
    );
    expect(memberDeps.setLogsLiveSignal).toHaveBeenCalledTimes(1);
    expect(memberDeps.setFactionRefreshSeq).toHaveBeenCalledTimes(1);
    expect(memberDeps.scheduleUserRefresh).not.toHaveBeenCalled();
    expect(memberDeps.scheduleListFactions).not.toHaveBeenCalled();

    // 操作者本人には通知を出さない
    const leaderDeps = createMockDeps();
    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        name: '新勢力',
        old_name: '旧勢力',
        renamed_by_leader: true,
        actor_user_id: 10,
      },
      leaderDeps
    );
    expect(leaderDeps.pushNotification).not.toHaveBeenCalled();
    expect(leaderDeps.scheduleUserRefresh).not.toHaveBeenCalled();
    expect(leaderDeps.scheduleListFactions).not.toHaveBeenCalled();

    // 他勢力メンバーにも通知を出さず、不要な一覧再取得を行わない
    const otherDeps = createMockDeps({
      stateRef: {
        current: {
          boardWidth: 64, boardHeight: 64,
          user: createMockUser({ id: 30, faction_id: 2 }),
          factions: [],
          diplomacy: createMockDiplomacy(),
          season: createMockSeason(),
        },
      },
    });
    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        name: '新勢力',
        old_name: '旧勢力',
        renamed_by_leader: true,
        actor_user_id: 10,
      },
      otherDeps
    );
    expect(otherDeps.pushNotification).not.toHaveBeenCalled();
    expect(otherDeps.scheduleListFactions).not.toHaveBeenCalled();

    // 管理者改名でも同様に管理者名義の通知を出し、不要な再取得を行わない
    const adminRenamedDeps = createMockDeps({
      stateRef: {
        current: {
          boardWidth: 64, boardHeight: 64,
          user: createMockUser({ id: 20, faction_id: 1 }),
          factions: [],
          diplomacy: createMockDiplomacy(),
          season: createMockSeason(),
        },
      },
    });
    processServerEvent(
      {
        type: 'faction_updated',
        faction_id: 1,
        name: '管理者改名後',
        old_name: '新勢力',
        renamed_by_admin: true,
      },
      adminRenamedDeps
    );
    expect(adminRenamedDeps.pushNotification).toHaveBeenCalledWith(
      'faction',
      '勢力名変更',
      '管理者により所属勢力名が「新勢力」から「管理者改名後」に変更されました',
      'info',
      { pushTarget: true }
    );
    expect(adminRenamedDeps.setFactionRefreshSeq).toHaveBeenCalledTimes(1);
    expect(adminRenamedDeps.scheduleUserRefresh).not.toHaveBeenCalled();
    expect(adminRenamedDeps.scheduleListFactions).not.toHaveBeenCalled();
  });

  it('encirclement_captured は被害勢力メンバーにのみハイライト座標付きで通知を追加する', () => {
    const victimDeps = createMockDeps();
    processServerEvent(
      {
        type: 'encirclement_captured',
        victim_faction_id: 1,
        capturing_faction_id: 2,
        capturing_faction_name: '赤帝国',
        captured_count: 3,
        cells: [
          [10, 20],
          [11, 20],
        ],
      },
      victimDeps
    );
    expect(victimDeps.pushNotification).toHaveBeenCalledWith(
      'war',
      '包囲による領土陥落',
      '勢力「赤帝国」の包囲により孤立領土 3 マスが陥落しました',
      'war',
      {
        pushTarget: true,
        highlightCells: [
          [10, 20],
          [11, 20],
        ],
      }
    );

    const otherDeps = createMockDeps();
    processServerEvent(
      {
        type: 'encirclement_captured',
        victim_faction_id: 99,
        capturing_faction_id: 2,
        capturing_faction_name: '赤帝国',
        captured_count: 3,
        cells: [[10, 20]],
      },
      otherDeps
    );
    expect(otherDeps.pushNotification).not.toHaveBeenCalled();
  });

  it('faction_extinct と faction_deleted 受信時にセルメタキャッシュを破棄する', () => {
    const deps = createMockDeps();
    clearCellMetaCacheSpy.mockClear();

    processServerEvent(
      {
        type: 'faction_extinct',
        faction_id: 2,
        faction_name: '滅亡勢力',
        reason: 'no_core',
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(1);

    processServerEvent(
      {
        type: 'faction_deleted',
        faction_id: 3,
        name: '削除勢力',
        reason: 'dissolved',
      },
      deps
    );
    expect(clearCellMetaCacheSpy).toHaveBeenCalledTimes(2);
  });

  it('session_revoked 受信時はログイン中のみ私的状態を初期化後にトースト通知を表示する', () => {
    const callOrder: string[] = [];
    const loggedInDeps = createMockDeps({
      resetPrivateStateOnAuthLoss: vi.fn(() => callOrder.push('reset')),
      addToast: vi.fn(() => callOrder.push('toast')),
    });
    processServerEvent({ type: 'session_revoked' }, loggedInDeps);
    expect(loggedInDeps.resetPrivateStateOnAuthLoss).toHaveBeenCalledTimes(1);
    expect(loggedInDeps.addToast).toHaveBeenCalledWith(
      'セッションが終了しました。必要に応じて再度ログインしてください',
      'info'
    );
    expect(callOrder).toEqual(['reset', 'toast']);

    const anonDeps = createMockDeps({
      stateRef: {
        current: {
          boardWidth: 64, boardHeight: 64,
          user: null,
          factions: [],
          diplomacy: createMockDiplomacy(),
          season: createMockSeason(),
        },
      },
    });
    processServerEvent({ type: 'session_revoked' }, anonDeps);
    expect(anonDeps.resetPrivateStateOnAuthLoss).not.toHaveBeenCalled();
    expect(anonDeps.addToast).not.toHaveBeenCalled();
  });

  it('ceasefire_cancelled 受信時に宛先勢力のアクション通知を既読化し、操作者以外の当事者へ通知して外交情報を更新する', () => {
    const targetDeps = createMockDeps();
    targetDeps.stateRef.current.user = createMockUser({ id: 20, faction_id: 2 });
    processServerEvent(
      {
        type: 'ceasefire_cancelled',
        proposal_id: 55,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '赤国',
        to_faction_name: '青国',
        actor_user_id: 10,
      },
      targetDeps
    );
    expect(targetDeps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 1);
    expect(targetDeps.pushNotification).toHaveBeenCalledWith(
      'ceasefire',
      '停戦提案取り下げ',
      '「赤国」が「青国」への停戦提案を取り下げました',
      'info',
      { pushTarget: false }
    );
    expect(targetDeps.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);

    // 操作者本人にはインアプリ通知を重複追加しない（外交更新は実行する）
    const actorDeps = createMockDeps();
    actorDeps.stateRef.current.user = createMockUser({ id: 10, faction_id: 1 });
    processServerEvent(
      {
        type: 'ceasefire_cancelled',
        proposal_id: 55,
        from_faction_id: 1,
        to_faction_id: 2,
        from_faction_name: '赤国',
        to_faction_name: '青国',
        actor_user_id: 10,
      },
      actorDeps
    );
    expect(actorDeps.markActionNotificationsRead).not.toHaveBeenCalled();
    expect(actorDeps.pushNotification).not.toHaveBeenCalled();
    expect(actorDeps.scheduleDiplomacyRefreshNow).toHaveBeenCalledTimes(1);
  });

  it('管理者設定変更イベント (AP/コスト/ルール) で summary 付きならシステムカテゴリへ通知し、summary なしでは通知しない', () => {
    const deps = createMockDeps();

    processServerEvent(
      {
        type: 'ap_config_updated',
        ap_config: { initial_ap: 100, max_ap: 120, refill_min: 10, refill_max: 20, endgame_threshold_pct: 20, endgame_ap_multiplier: 2 },
        effective_max_ap: 120,
        endgame_boost: false,
        summary: 'AP 設定を変更した（上限 100 AP → 120 AP）',
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'info',
      'AP設定変更',
      'AP 設定を変更した（上限 100 AP → 120 AP）',
      'info'
    );

    processServerEvent(
      {
        type: 'cost_config_updated',
        cost_config: { claim_cost: 2 },
        summary: 'コスト設定を変更した（空き地 1 AP → 2 AP）',
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'info',
      'コスト設定変更',
      'コスト設定を変更した（空き地 1 AP → 2 AP）',
      'info'
    );

    processServerEvent(
      {
        type: 'rules_config_updated',
        game_rules: { max_layers: 6 },
        summary: 'ゲームルールを変更した（最大層数 5 層 → 6 層）',
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'info',
      'ゲームルール変更',
      'ゲームルールを変更した（最大層数 5 層 → 6 層）',
      'info'
    );
    expect(deps.addToast).not.toHaveBeenCalled();

    // summary なし（変更なし・ブースト切替のみ等）では通知もトーストも出さない
    const noSummaryDeps = createMockDeps();
    processServerEvent(
      {
        type: 'ap_config_updated',
        ap_config: { initial_ap: 100, max_ap: 100, refill_min: 10, refill_max: 20, endgame_threshold_pct: 20, endgame_ap_multiplier: 2 },
        effective_max_ap: 200,
        endgame_boost: true,
      },
      noSummaryDeps
    );
    processServerEvent({ type: 'cost_config_updated', cost_config: { claim_cost: 1 } }, noSummaryDeps);
    processServerEvent({ type: 'rules_config_updated', game_rules: { max_layers: 5 } }, noSummaryDeps);
    expect(noSummaryDeps.pushNotification).not.toHaveBeenCalled();
    expect(noSummaryDeps.addToast).not.toHaveBeenCalled();
  });

  it('併合 cession_accepted 受信時に消滅勢力の通知・外交・ピン留め・モーダル・旧戦争相手の自動塗り同期を整合処理する', () => {
    const deps = createMockDeps();
    deps.modalRef.current = 'online';
    deps.stateRef.current.user = createMockUser({
      id: 99,
      faction_id: 3,
      auto_paint_strategy: 'invade',
      auto_paint_strategy_faction_id: 2,
    });
    deps.stateRef.current.factions = [
      {
        id: 1,
        name: '吸収国',
        color_id: 1,
        leader_user_id: 10,
        leader_name: 'a',
        initial_core_used: 0,
        member_count: 2,
        territory_count: 10,
        core_count: 1,
        join_policy: 0,
      },
      {
        id: 2,
        name: '被併合国',
        color_id: 2,
        leader_user_id: 20,
        leader_name: 'b',
        initial_core_used: 0,
        member_count: 1,
        territory_count: 5,
        core_count: 1,
        join_policy: 0,
      },
      {
        id: 3,
        name: '第三国',
        color_id: 3,
        leader_user_id: 99,
        leader_name: 'c',
        initial_core_used: 0,
        member_count: 1,
        territory_count: 8,
        core_count: 1,
        join_policy: 0,
      },
    ];
    deps.stateRef.current.diplomacy = {
      wars: [{ faction_a: 2, faction_b: 3, started_at: '2026-01-01T00:00:00Z' }],
      ceasefire_proposals: [
        { id: 50, from_faction_id: 2, to_faction_id: 3, created_at: '2026-01-01T00:00:00Z' },
      ],
      truces: [],
      cession_proposals: [
        {
          id: 102,
          from_faction_id: 2,
          to_faction_id: 1,
          direction: 'offer',
          mode: 'all',
          cell_count: 5,
          core_count: 1,
          bbox: [0, 0, 2, 2],
          created_at: '2026-01-01T00:00:00Z',
        },
        {
          id: 205,
          from_faction_id: 2,
          to_faction_id: 3,
          direction: 'offer',
          mode: 'partial',
          cell_count: 2,
          core_count: 0,
          bbox: [0, 0, 1, 1],
          created_at: '2026-01-01T00:00:00Z',
        },
      ],
    };

    processServerEvent(
      {
        type: 'cession_accepted',
        proposal_id: 102,
        from_faction_id: 2,
        to_faction_id: 1,
        from_faction_name: '被併合国',
        to_faction_name: '吸収国',
        direction: 'offer',
        mode: 'all',
        is_annexation: true,
        ceded_cells: 5,
        ceded_cores: 1,
        transferred_members: 1,
        transferred_member_uids: [20],
        actor_user_id: 10,
      },
      deps
    );

    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 102);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 2);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 205);
    expect(deps.stateRef.current.factions.map((f) => f.id)).toEqual([1, 3]);
    expect(deps.stateRef.current.diplomacy.wars).toEqual([]);
    expect(deps.stateRef.current.diplomacy.ceasefire_proposals).toEqual([]);
    expect(deps.stateRef.current.diplomacy.cession_proposals).toEqual([]);
    expect(deps.setFactionRefreshSeq).toHaveBeenCalled();
    expect(deps.setOnlineUsersLiveSignal).toHaveBeenCalled();
    expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(1);

    const pinnedUpdater = (deps.setPinnedFactionId as ReturnType<typeof vi.fn>).mock.calls[0][0] as (
      prev: number
    ) => number;
    expect(pinnedUpdater(2)).toBe(0);
    expect(pinnedUpdater(3)).toBe(3);

    const pendingWarUpdater = (deps.setPendingWar as ReturnType<typeof vi.fn>).mock.calls[0][0] as (
      prev: { targetFactionId: number } | null
    ) => unknown;
    expect(pendingWarUpdater({ targetFactionId: 2 })).toBeNull();
    expect(pendingWarUpdater({ targetFactionId: 1 })).toEqual({ targetFactionId: 1 });
  });

  it('分離独立した本人 (isSelf) の faction_seceded 受信時に旧勢力の要対応通知と割譲確認を即時クリアする', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 20, faction_id: 1 });

    processServerEvent(
      {
        type: 'faction_seceded',
        faction_id: 9,
        leader_user_id: 20,
        leader_name: 'rebel',
        origin_faction_id: 1,
        origin_faction_name: '元勢力',
        name: '独立国',
        origin_extinct: false,
      },
      deps
    );

    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('join_request');
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer');
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer');
    expect(deps.setCessionConfirm).toHaveBeenCalledWith(null);
    expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.addToast).not.toHaveBeenCalled();
  });

  it('game_title_updated 受信時に season.game_title を即時更新し世代を進める', () => {
    const deps = createMockDeps();
    const initialGen = deps.seasonStatusGenRef.current;

    processServerEvent(
      { type: 'game_title_updated', game_title: '新・勢力図 2026' },
      deps
    );
    expect(deps.seasonStatusGenRef.current).toBe(initialGen + 1);
    expect(deps.updateSeasonState).toHaveBeenCalledTimes(1);
    const updater = vi.mocked(deps.updateSeasonState).mock.calls[0][0] as (
      prev: typeof deps.stateRef.current.season
    ) => typeof deps.stateRef.current.season;
    const nextSeason = updater(deps.stateRef.current.season);
    expect(nextSeason.game_title).toBe('新・勢力図 2026');
  });

  it('保留再生中の batch_discount_debt_updated は保留時間ぶん期限を減算し、古い通知の無視・順序不明時の再取得を行う', () => {
    const nowSpy = vi.spyOn(Date, 'now');
    try {
      const updateBatchDiscountDebt = vi.fn();
      const deps = createMockDeps();
      deps.updateBatchDiscountDebt = updateBatchDiscountDebt;
      const baseEvent = {
        type: 'batch_discount_debt_updated',
        user_id: 10,
        faction_id: 2,
        season_id: 5,
        map_generation: 3,
        debt_x100: 40,
        ttl_ms: 10_000,
      };

      // 1. /me 飛行中 (queuedAtMs >= userFetchStartMs) に届き 2000ms 保留された通知 → 残期限を 8000ms に減算して適用＋再取得予約
      deps.replayContextRef.current = {
        seqOverride: 1,
        userFetchStartMs: 1_000,
        diplomacyFetchStartMs: 1_000,
        preReloadFactionId: 0,
      };
      deps.replayItemQueuedAtRef.current = 1_500;
      nowSpy.mockReturnValue(3_500);
      processServerEvent(baseEvent, deps);
      expect(updateBatchDiscountDebt).toHaveBeenCalledWith(40, 8_000, {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 3,
      });
      expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(1);

      // 2. 保留中に期限切れになった通知 (elapsed >= ttl_ms) → 期限延長せず 0/0 として適用
      updateBatchDiscountDebt.mockClear();
      nowSpy.mockReturnValue(15_000);
      processServerEvent(baseEvent, deps);
      expect(updateBatchDiscountDebt).toHaveBeenCalledWith(0, 0, expect.objectContaining({ source: 'ws' }));

      // 3. /me 開始より前に届いていた旧通知 (queuedAtMs < userFetchStartMs) → /me の最新値を上書きしない
      updateBatchDiscountDebt.mockClear();
      vi.mocked(deps.scheduleUserRefresh).mockClear();
      deps.replayItemQueuedAtRef.current = 900;
      nowSpy.mockReturnValue(3_500);
      processServerEvent(baseEvent, deps);
      expect(updateBatchDiscountDebt).not.toHaveBeenCalled();
      expect(deps.scheduleUserRefresh).not.toHaveBeenCalled();

      // 4. 保留時刻不明で順序を確定できない場合 → 適用せず再取得のみ予約する
      deps.replayItemQueuedAtRef.current = 0;
      processServerEvent(baseEvent, deps);
      expect(updateBatchDiscountDebt).not.toHaveBeenCalled();
      expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(1);
    } finally {
      nowSpy.mockRestore();
    }
  });

  it('war_declared に campaign_ended=true がある場合は同盟向け参戦要請を出さない', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 30, faction_id: 3 });
    deps.stateRef.current.diplomacy.alliances = [
      { id: 1, name: '同盟A', members: [1, 3], leader_faction_id: 1, pending_invites: [] },
    ] as unknown as typeof deps.stateRef.current.diplomacy.alliances;

    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 1,
        attacker_name: '攻撃側',
        defender_faction_id: 2,
        defender_name: '防衛側',
        campaign_ended: true,
      },
      deps
    );
    expect(deps.pushNotification).not.toHaveBeenCalled();

    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 1,
        attacker_name: '攻撃側',
        defender_faction_id: 4,
        defender_name: '別防衛側',
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war',
      '参戦要請',
      '攻撃側 が開戦しました。勢力主・副主が任意参戦できます。',
      'info',
      { pushTarget: true }
    );
  });

  it('分離独立時の防衛同盟通知は pushTarget:true となり、停戦満了再参戦の文面・種別はサーバー保存履歴と一致する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 20, faction_id: 3 });
    deps.stateRef.current.diplomacy.alliances = [
      { id: 1, name: '防衛同盟', color_id: 2, members: [2, 3], leader: 2 },
    ] as unknown as typeof deps.stateRef.current.diplomacy.alliances;

    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 9,
        attacker_name: '独立国',
        defender_faction_id: 2,
        defender_name: '母国',
        from_secession: true,
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war',
      '同盟国の防衛',
      '母国 が侵略されました。停戦中の相手を除き自動参戦します。',
      'war',
      { pushTarget: true }
    );

    processServerEvent(
      {
        type: 'truce_expired',
        resumed: true,
        faction_a: 3,
        faction_b: 9,
        faction_a_name: '同盟国',
        faction_b_name: '独立国',
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war',
      '同盟防衛',
      '「同盟国」と「独立国」の停戦期間が終了し、同盟防衛のため交戦を開始しました',
      'war',
      { pushTarget: true }
    );
  });

  it('hourly_tick の手動・定期種別と旧イベント互換を正しく表示する (Issue 9)', () => {
    const deps = createMockDeps();
    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 12,
        is_manual: true,
        promoted_cores: 1,
        encircled_captures: 0,
        ap_refilled: true,
        tick_interval_minutes: 60,
      },
      deps
    );
    expect(deps.addToast).toHaveBeenLastCalledWith(
      '手動Tick (#12): AP配布・中核昇格 1マス',
      'success'
    );

    // 最終回の手動Tick（ap_refilled: false）
    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 13,
        is_manual: true,
        promoted_cores: 0,
        encircled_captures: 0,
        ap_refilled: false,
        tick_interval_minutes: 5,
      },
      deps
    );
    expect(deps.addToast).toHaveBeenLastCalledWith(
      '手動Tick (#13): 中核昇格 0マス',
      'success'
    );

    // is_manual なしの旧イベントでも定期Tickとして読み込める
    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 14,
        promoted_cores: 2,
        encircled_captures: 0,
        ap_refilled: true,
        tick_interval_minutes: 5,
      },
      deps
    );
    expect(deps.pushNotification).toHaveBeenLastCalledWith(
      'info', '定期Tick', '(#14): AP配布・中核昇格 2マス', 'success',
      expect.objectContaining({ localOnly: true, read: true, periodic: true })
    );
  });

  it('勢力の部分更新で取得中の一覧を無効化した場合だけ後続の一覧再取得を保証し、単独更新では増やさない', () => {
    const inFlightListFactionsCountRef = { current: 0 };
    const deps = createMockDeps({
      inFlightListFactionsCountRef,
    });

    // 1. 一覧取得が飛行していない単独の改名・色変更では不要な全件取得を行わない
    processServerEvent(
      { type: 'faction_updated', faction_id: 2, name: '新勢力名', renamed_by_leader: true },
      deps
    );
    processServerEvent(
      { type: 'faction_updated', faction_id: 2, color_id: 9 },
      deps
    );
    expect(deps.listFactionsGenRef.current).toBe(2);
    expect(deps.scheduleListFactions).not.toHaveBeenCalled();

    // 2. 別勢力の新設などで /api/factions が取得中だった場合は無効化に伴い後続取得を一度保証する
    inFlightListFactionsCountRef.current = 1;
    processServerEvent(
      { type: 'faction_updated', faction_id: 2, name: 'さらに改名', renamed_by_leader: true },
      deps
    );
    expect(deps.listFactionsGenRef.current).toBe(3);
    expect(deps.scheduleListFactions).toHaveBeenCalledTimes(1);
  });
});

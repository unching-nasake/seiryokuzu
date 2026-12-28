import { createEncirclementSyncController } from './gameWorkers/encirclementSync';
import { restoreSupply } from '../mapEffects';
import { makeDeps } from './gameWorkers/netWorkerHandler.testHelpers';
import { describe, expect, it, vi } from 'vitest';
import { applyAutoPaintSyncToUser, buildAutoPaintDraftFromUser } from '../../shared/autoPaint';
import { CessionProposalDetail, DiplomacyState } from '../../shared/protocol';
import { filterDiplomacyWithoutFaction } from './serverEvent/helpers';
import { campaignStats } from '../../shared/diplomacy';
import { processServerEvent, ServerEventDeps } from './processServerEvent';
import { createMockDeps, createMockUser } from './processServerEvent.testHelpers';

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

describe('processServerEvent (faction, cession & cache)', () => {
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
      'info',
      { localOnly: true }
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
          current: buildAutoPaintDraftFromUser(createMockUser({ auto_paint_reserve_ap: 25 })),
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
      { pushTarget: false, localOnly: true }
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

    deps.stateRef.current.diplomacy.point_proposals = [4, 2].map(id => ({
      id, from_faction_id: 1, to_faction_id: id, from_faction_name: 'B', to_faction_name: String(id), amount: 100, created_at: 'now',
    }));
    // 無関係な併合(C=3, D=4)では proposalId と消滅勢力 ID を渡して対象を絞り、全件失効(0のみ)を呼ばない
    deps.stateRef.current.diplomacy.cession_proposals = [
      { ...previewStub(501), from_faction_id: 1, to_faction_id: 2, cell_count: 1, core_count: 0 },
      { ...previewStub(502), from_faction_id: 4, to_faction_id: 1, cell_count: 1, core_count: 0 },
    ];
    processServerEvent(
      {
        type: 'cession_accepted',
        proposal_id: 999,
        from_faction_id: 4,
        to_faction_id: 3,
        from_faction_name: 'D',
        to_faction_name: 'C',
        direction: 'offer',
        mode: 'all',
        is_annexation: true,
        ceded_cells: 1,
        ceded_cores: 1,
        transferred_members: 1,
        transferred_member_uids: [99],
        actor_user_id: 99,
      },
      deps
    );
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('point_request', 4);
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('point_request', 2);
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('point_request');
    expect(deps.stateRef.current.diplomacy.point_proposals?.map(p => p.id)).toEqual([2]);
    expect(deps.invalidateCessionProposal).toHaveBeenCalledWith(999);
    expect(deps.invalidateCessionProposal).toHaveBeenCalledWith(0, 4);
    expect(deps.invalidateCessionProposal).toHaveBeenCalledWith(502);
    expect(deps.invalidateCessionProposal).not.toHaveBeenCalledWith(0);
    expect(deps.invalidateCessionProposal).not.toHaveBeenCalledWith(501);
    (deps.invalidateCessionProposal as ReturnType<typeof vi.fn>).mockClear();
    (deps.setCessionConfirm as ReturnType<typeof vi.fn>).mockClear();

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

  it('加入禁止の発効による戦況再取得は第三国の開戦確認を維持し、解散で解除する', () => {
    const deps = createMockDeps();
    processServerEvent({ type: 'campaign_changed' }, deps);
    expect(deps.setPendingWar).not.toHaveBeenCalled();
    processServerEvent({ type: 'alliance_changed', scope_changed: false }, deps);
    expect(deps.setPendingWar).not.toHaveBeenCalled();
    processServerEvent({ type: 'alliance_changed' }, deps);
    expect(deps.setPendingWar).toHaveBeenCalledWith(null);
  });

  it('加盟申請の更新では開戦確認と盤面キャッシュを維持し、加盟成立で失効させる', () => {
    const deps = createMockDeps();
    clearCellMetaCacheSpy.mockClear();
    processServerEvent({ type: 'alliance_requests_changed' }, deps);
    processServerEvent({ type: 'alliance_changed', scope_changed: false }, deps);
    expect(deps.scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(2);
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

  it('非代表の未参戦国が滅亡しても一括停戦提案を維持し、代表または共同交戦の当事国なら失効させる', () => {
    const offer = { id: 5, from: 3, to: 1, expires_in: 7, effective_in: 17 };
    const diplomacy: DiplomacyState = {
      wars: [2, 4].map(id => ({
        war_id: 7, faction_a: Math.min(id, 3), faction_b: Math.max(id, 3),
        attacker_faction_id: id, started_at: '',
      })),
      truces: [], ceasefire_proposals: [],
      alliances: [{ id: 8, name: '同盟', color_id: 1, members: [1, 2, 4, 5] }],
      campaigns: [{ id: 7, attacker: 2, defender: 3, attack_name: '同盟', defense_name: null,
        started_at: '', offers: [offer], waiting: [],
        members: [1, 2, 3, 4, 5].map(id => ({
          id, name: String(id), alliance_id: id === 3 ? null : 8, leader: id === 3 ? 3 : 1,
          attacking: Number(id !== 3), joined: Number(id !== 5 && id !== 1), alive: 1, captured: 0, lost: 0,
        })),
      }],
    };
    const after = (id: number) => filterDiplomacyWithoutFaction(diplomacy, id).campaigns![0];
    expect(after(5).offers).toEqual([offer]);
    expect(after(1).offers).toEqual([]);
    expect(after(2).offers).toEqual([]);
  });

  it('同盟戦の継続中に滅亡で終了したペアの戦績を引き継ぎ、最後の対戦相手を失った参戦待ちを除く', () => {
    const d: DiplomacyState = {
      wars: [
        { war_id: 7, faction_a: 1, faction_b: 2, started_at: '', faction_a_captures: 10, faction_b_captures: 4 },
        { war_id: 7, faction_a: 3, faction_b: 4, started_at: '', faction_a_captures: 5 },
      ],
      truces: [{ faction_a: 1, faction_b: 4, remaining_ticks: 3, started_at: '' }],
      ceasefire_proposals: [],
      alliances: [
        { id: 7, name: '攻撃同盟', color_id: 0, members: [1] },
        { id: 8, name: '同盟', color_id: 1, members: [2, 4] },
      ],
      campaigns: [{ id: 7, attacker: 1, defender: 2, attack_name: '攻撃同盟', defense_name: '同盟',
        started_at: '', offers: [], waiting: [[1, 4]], effective_in: 9,
        members: [1, 2, 3, 4].map(id => ({
          id, name: String(id), alliance_id: id === 3 ? null : id === 1 ? 7 : 8,
          leader: id === 3 ? null : id === 1 ? 1 : 2,
          attacking: id % 2, joined: 1, alive: 1, captured: 2, lost: 2,
        })),
      }],
    };
    const next = filterDiplomacyWithoutFaction(d, 2);
    const c = next.campaigns![0];
    const totals = campaignStats(c, next.wars);
    expect(totals.roster.get(1)).toMatchObject({ captured: 12, lost: 6 });
    expect(totals.roster.get(2)).toMatchObject({ captured: 6, lost: 12, alive: 0 });
    expect(totals.roster.get(3)).toMatchObject({ captured: 7, lost: 2 });
    expect(c.waiting).toEqual([]);
    expect(c.effective_in).toBeNull();
    expect(filterDiplomacyWithoutFaction(next, 2)).toEqual(next);

    // 脱退済みの3だけが滅亡した場合、1と2の共同交戦・停戦予定と4への参戦待ちは続く。
    const separate = filterDiplomacyWithoutFaction(d, 3).campaigns![0];
    expect(separate.waiting).toEqual([[1, 4]]);
    expect(separate.effective_in).toBe(9);
    expect(separate.members.find(m => m.id === 1)).toMatchObject({ captured: 2, lost: 2 });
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

  it('滅亡・削除した勢力が宗主または保護国となる保護関係と未処理提案を即時除去し、無関係な組は維持する', () => {
    const base = {
      wars: [],
      truces: [],
      ceasefire_proposals: [],
      protectorates: [
        { id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' },
        { id: 2, suzerain_faction_id: 3, protectorate_faction_id: 1, created_at: '' },
        { id: 3, suzerain_faction_id: 4, protectorate_faction_id: 5, created_at: '' },
      ],
      protectorate_proposals: [
        { id: 10, suzerain_faction_id: 1, protectorate_faction_id: 6, initiated_by: 'suzerain' as const, created_at: '' },
        { id: 11, suzerain_faction_id: 7, protectorate_faction_id: 1, initiated_by: 'protectorate' as const, created_at: '' },
        { id: 12, suzerain_faction_id: 4, protectorate_faction_id: 8, initiated_by: 'suzerain' as const, created_at: '' },
      ],
    };
    const after = filterDiplomacyWithoutFaction(base, 1);
    expect(after.protectorates?.map((p) => p.id)).toEqual([3]);
    expect(after.protectorate_proposals?.map((p) => p.id)).toEqual([12]);

    const onlyProposal = filterDiplomacyWithoutFaction(
      {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        protectorates: [{ id: 3, suzerain_faction_id: 4, protectorate_faction_id: 5, created_at: '' }],
        protectorate_proposals: [
          { id: 10, suzerain_faction_id: 1, protectorate_faction_id: 6, initiated_by: 'suzerain' as const, created_at: '' },
        ],
      },
      1
    );
    expect(onlyProposal.protectorate_proposals).toEqual([]);
    expect(onlyProposal.protectorates?.map((p) => p.id)).toEqual([3]);

    const onlyRelation = filterDiplomacyWithoutFaction(
      {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        protectorates: [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2, created_at: '' }],
        protectorate_proposals: [
          { id: 12, suzerain_faction_id: 4, protectorate_faction_id: 8, initiated_by: 'suzerain' as const, created_at: '' },
        ],
      },
      1
    );
    expect(onlyRelation.protectorates).toEqual([]);
    expect(onlyRelation.protectorate_proposals?.map((p) => p.id)).toEqual([12]);
  });

  it('hourly_tick・開戦・停戦・ルール変更でセルメタキャッシュを無効化し、定期Tickは通知しない', () => {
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
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.addToast).not.toHaveBeenCalled();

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

  it('陥落有効時でも alliance_changed / protectorate_changed で reset=true の包囲マップ再取得を要求する', () => {
    const refreshEncirclementTicks = vi.fn();
    const deps = createMockDeps({ refreshEncirclementTicks });
    deps.stateRef.current.season.game_rules = {
      ...deps.stateRef.current.season.game_rules,
      encirclement_capture_ticks: 10,
    } as typeof deps.stateRef.current.season.game_rules;

    processServerEvent({ type: 'alliance_changed' }, deps);
    processServerEvent({ type: 'protectorate_changed' }, deps);
    expect(refreshEncirclementTicks).toHaveBeenCalledTimes(2);
    expect(refreshEncirclementTicks).toHaveBeenNthCalledWith(1, true, true);
    expect(refreshEncirclementTicks).toHaveBeenNthCalledWith(2, true, true);
    processServerEvent({ type: 'campaign_changed' }, deps);
    expect(refreshEncirclementTicks).toHaveBeenNthCalledWith(3, true, true);
    for (let i = 0; i < 20; i++) processServerEvent({ type: 'campaign_changed', scope_changed: false }, deps);
    expect(refreshEncirclementTicks).toHaveBeenCalledTimes(3);
    processServerEvent({ type: 'encirclement_changed', board_version: 11 }, deps);
    expect(refreshEncirclementTicks).toHaveBeenNthCalledWith(4, false, true, 11);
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

  it('faction_extinct / faction_deleted で対象勢力のみ point_request 既読化と point_proposals 失効を行う', () => {
    for (const eventType of ['faction_extinct', 'faction_deleted'] as const) {
      const proposalFromA = {
        id: 1,
        from_faction_id: 2,
        from_faction_name: '勢力A',
        to_faction_id: 1,
        to_faction_name: '自勢力B',
        amount: 50,
        created_at: '2026-01-01T00:00:00Z',
        expires_at: '2026-01-02T00:00:00Z',
      };
      const proposalFromC = {
        id: 2,
        from_faction_id: 3,
        from_faction_name: '勢力C',
        to_faction_id: 1,
        to_faction_name: '自勢力B',
        amount: 30,
        created_at: '2026-01-01T00:00:00Z',
        expires_at: '2026-01-02T00:00:00Z',
      };
      const deps = createMockDeps();
      deps.stateRef.current.user = createMockUser({ id: 10, faction_id: 1 });
      deps.stateRef.current.diplomacy = {
        wars: [],
        ceasefire_proposals: [],
        truces: [],
        cession_proposals: [],
        point_proposals: [proposalFromA, proposalFromC],
      };

      processServerEvent({ type: eventType, faction_id: 2, name: '勢力A' }, deps);

      expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('point_request', 2);
      expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('point_request', 3);
      expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('point_request');
      expect(deps.stateRef.current.diplomacy.point_proposals).toEqual([proposalFromC]);
    }
  });

});

it('Botの橋だけの差分と確定通知から別クライアントで離島の補給復旧を描画する', async () => {
  vi.useFakeTimers();
  const { buffers, deps } = makeDeps();
  Object.assign(buffers, { boardWidth: 100, boardHeight: 100, rawCells: new Uint8Array(80000) });
  buffers.rawCells.set([1, 1, 1, 0, 1], 180 * 8);
  const fx = deps.params.fxListRef.current;
  const supply = { current: new Map() };
  const ctrl = createEncirclementSyncController({
    encirclementTicksMapRef: { current: new Map() }, supplyCutTicksMapRef: supply,
    logicWorkerRef: { current: null }, refreshActiveInspectRef: { current: vi.fn() },
    scheduleMultiSelectPlanRef: { current: vi.fn() }, unmountedRef: { current: false },
    onSupplyRestored: (prev, next, label) => restoreSupply(fx, prev, next, buffers, 0, label),
  });
  vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce({ ok: true, json: async () =>
    ({ board_version: 0, supply_cut_cells: [[180, 1, 2]] }) })
    .mockResolvedValue({ ok: true, json: async () => ({ board_version: 2, supply_cut_cells: [] }) }));
  try {
    ctrl.noteSnapshotBoardVersion(0, 1, true, 1);
    await ctrl.refreshEncirclementTicks();
    ctrl.noteDiffBoardVersion(1, [402]);
    ctrl.noteDiffBoardVersion(2, [404]);
    expect(supply.current.has(180)).toBe(true);
    processServerEvent({ type: 'encirclement_changed', board_version: 2 },
      createMockDeps({ refreshEncirclementTicks: ctrl.scheduleJitteredEncirclementTicksRefresh }));
    await vi.advanceTimersByTimeAsync(150);
    expect(supply.current.size).toBe(0);
    expect(fx).toMatchObject([{ kind: 'supply', x: 80, y: 1, text: '補給復旧' }]);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

import { describe, expect, it, vi } from 'vitest';
import { mergeServerNotifications, sameNotificationEvent } from '../../shared/notifications';
import { NotificationItem, SeasonStatus } from '../../shared/protocol';
import { processServerEvent } from './processServerEvent';
import { createMockDeps, createMockSeason, createMockUser } from './processServerEvent.testHelpers';

describe('processServerEvent (war & diplomacy)', () => {
  it.each([true, false])('同盟招待のキュー受理=%sを宛先限定で通知する', queued => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ faction_id: 3 });
    const invite = { type: 'alliance_invited', message: '招待', invited: 3, push_queued: queued };
    processServerEvent({ ...invite, invited: 4 }, deps);
    expect(deps.pushNotification).not.toHaveBeenCalled();
    processServerEvent(invite, deps);
    expect(deps.pushNotification).toHaveBeenCalledWith('faction', '同盟招待', '招待', 'info', { pushTarget: queued });
  });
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

  it('人数の欠落で旧HTTP世代を失効し、次のWS通知で再びHTTPの上書きを止める', () => {
    const gen = { current: 0 };
    const deps = createMockDeps({ onlineCountWsGenRef: gen });
    processServerEvent({ type: 'online_users', count: 3 }, deps);
    processServerEvent({ type: 'metadata_resync_required' }, deps);
    expect(deps.onlineCountFromWsRef.current).toBe(false);
    expect(gen.current).toBe(2);
    processServerEvent({ type: 'online_users', count: 2 }, deps);
    expect(deps.onlineCountFromWsRef.current).toBe(true);
    expect(gen.current).toBe(3);
    expect(deps.setOnlineUserCount).toHaveBeenLastCalledWith(2);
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

  it('上限でAPが変化しなかった場合は加算成功と表示せず、旧通知では残高を表示する', () => {
    const deps = createMockDeps();
    const grant = { type: 'ap_granted', ap: 100, mode: 'add', delta: 10 };
    processServerEvent({ ...grant, applied_delta: 0 }, deps);
    expect(deps.addToast).toHaveBeenLastCalledWith(expect.stringContaining('増減はありません'), 'info');
    processServerEvent(grant, deps);
    expect(deps.addToast).toHaveBeenLastCalledWith(expect.stringContaining('100 AP に変更'), 'info');
    processServerEvent({ type: 'ap_granted', all: true, mode: 'add', delta: -10 }, deps);
    expect(deps.addToast).toHaveBeenLastCalledWith(expect.stringContaining('残高・上限の範囲で -10'), 'info');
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

  it.each([1, 2, 99])('独立戦争の確定で当該関係・不可侵だけを解除する (視点 %i)', async (faction_id) => {
    const deps = createMockDeps();
    deps.stateRef.current.user = { ...deps.stateRef.current.user!, faction_id };
    const old = {
      ...deps.stateRef.current.diplomacy,
      protectorates: [1, 3].map(id => ({ id, suzerain_faction_id: 2, protectorate_faction_id: id, created_at: '2026' })),
      truces: [2, 3].map(faction_b => ({ faction_a: 1, faction_b, remaining_ticks: 5, started_at: '2026' })),
    };
    deps.stateRef.current.diplomacy = old;
    const gen = deps.diplomacyGenRef.current;
    let resolve!: () => void;
    const pending = new Promise<void>(r => { resolve = r; }).then(() => {
      if (gen === deps.diplomacyGenRef.current) deps.stateRef.current.diplomacy = old;
    });
    processServerEvent({ type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 2, from_independence: true }, deps);
    resolve();
    await pending;
    expect(deps.stateRef.current.diplomacy.protectorates).toEqual([old.protectorates[1]]);
    expect(deps.stateRef.current.diplomacy.truces).toEqual([old.truces[1]]);
    expect(deps.stateRef.current.diplomacy.wars).toContainEqual(expect.objectContaining({ faction_a: 1, faction_b: 2 }));
  });

  it('独立戦争の war_declared で旧宗主国だけ保護が解除された場合も第三国の勢力一覧を即時更新し無関係勢力は維持する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = { ...deps.stateRef.current.user!, faction_id: 99 };
    deps.stateRef.current.factions = [
      { id: 1, name: '旧保護国', color_id: 1, leader_user_id: 1, leader_name: 'u1', initial_core_used: 0, territory_count: 5, core_count: 1, member_count: 1, protection_remaining_ticks: 0 },
      { id: 2, name: '旧宗主国', color_id: 2, leader_user_id: 2, leader_name: 'u2', initial_core_used: 0, territory_count: 10, core_count: 1, member_count: 1, protection_remaining_ticks: 5 },
      { id: 3, name: '無関係国', color_id: 3, leader_user_id: 3, leader_name: 'u3', initial_core_used: 0, territory_count: 4, core_count: 1, member_count: 1, protection_remaining_ticks: 7 },
    ];
    processServerEvent(
      {
        type: 'war_declared',
        attacker_faction_id: 1,
        defender_faction_id: 2,
        attacker_name: '旧保護国',
        defender_name: '旧宗主国',
        attacker_protection_broken: false,
        protection_broken_faction_ids: [2],
        from_independence: true,
        actor_user_id: 1,
      },
      deps
    );

    const byId = new Map(deps.stateRef.current.factions.map((f) => [f.id, f.protection_remaining_ticks]));
    expect(byId.get(1)).toBe(0);
    expect(byId.get(2)).toBe(0);
    expect(byId.get(3)).toBe(7);
    expect(deps.listFactionsGenRef.current).toBe(1);
    expect(deps.setFactionRefreshSeq).toHaveBeenCalledTimes(1);
    expect(deps.scheduleListFactions).toHaveBeenCalled();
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

  it('自分の参加申請の送信・取り下げを別タブで受信したら、通知を作らず本人情報だけ再取得する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ faction_id: 0 });
    const created = { type: 'faction_join_request_created', faction_id: 1, user_id: 10 };
    const cancelled = { ...created, type: 'faction_join_request_invalidated', reason: 'cancelled' };
    processServerEvent(created, deps);
    expect(deps.scheduleUserRefresh).toHaveBeenCalledOnce();
    processServerEvent(cancelled, deps);
    expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(2);

    processServerEvent({ ...created, user_id: 11 }, deps);
    deps.replayContextRef.current = {
      hasItemSeq: true, seqOverride: 3, userSeqAtStart: 4,
      userFetchStartMs: 200, diplomacyFetchStartMs: 200, preReloadFactionId: 0,
    };
    processServerEvent(created, deps);
    processServerEvent(cancelled, deps);
    expect(deps.scheduleUserRefresh).toHaveBeenCalledTimes(2);
    expect(deps.refreshMetadata).not.toHaveBeenCalled();
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalled();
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

  it.each([
    [11, false], [10, true], [undefined, true],
  ] as const)('承認操作中の停戦予定は実際の承認者を優先する（実行者 %s）', (actor, self) => {
    const deps = createMockDeps({
      recentSelfAcceptedCeasefireRef: {
        current: [{ token: 1, fromFactionId: 2, toFactionId: 1, at: Date.now() }],
      },
    });
    processServerEvent({
      type: 'ceasefire_scheduled', from_faction_id: 2, to_faction_id: 1,
      from_faction_name: '青葉', to_faction_name: '自勢力', effective_in: 6, actor_user_id: actor,
    }, deps);
    expect(deps.pushNotification).toHaveBeenCalledExactlyOnceWith(
      'ceasefire', '停戦予定', expect.any(String), 'success',
      { read: self, pushTarget: !self, skipToast: false }
    );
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
    expect(deps.stateRef.current.season.next_tick_unix).toBe(0);
    expect(deps.stateRef.current.season.endgame_boost_active).toBe(false);
    expect(deps.setFactions).toHaveBeenCalledWith([]);
    expect(deps.setLogsResetSignal).toHaveBeenCalledTimes(1);
    expect(deps.setLogsLiveSignal).not.toHaveBeenCalled();
  });

  it.each(['map_regenerated', 'season_reset'])('%s 直後から新しい盤面・予定時刻・AP上限を使う', (type) => {
    const deps = createMockDeps();
    const prev = createMockSeason({
      effective_max_ap: 80,
      game_rules: { max_ticks: 50, max_layers: 3 } as SeasonStatus['game_rules'],
    });
    deps.stateRef.current.season = prev;
    const map = { width: 1000, height: 500, seed: 1234 };
    processServerEvent({
      type, season_id: 3, season_number: 4, phase: 'active', season_start_unix: 100,
      board_width: map.width, board_height: map.height, map_params: map,
      endgame_boost: true, effective_max_ap: 160, max_ticks: 75,
      next_tick_unix: 400, season_end_unix: 5000, next_season_start_unix: null,
    }, deps);
    const expected = {
      season_id: 3, season_number: 4, phase: 'active', season_start_unix: 100,
      map_params: map, tick_number: 0, max_ticks: 75,
      game_rules: { max_ticks: 75, max_layers: 3 },
      endgame_boost_active: true, effective_max_ap: 160,
      next_tick_unix: 400, season_end_unix: 5000, next_season_start_unix: null,
    };
    expect(deps.stateRef.current.season).toMatchObject(expected);
    const update = vi.mocked(deps.setSeason).mock.calls[0][0] as (s: SeasonStatus) => SeasonStatus;
    expect(update(prev)).toMatchObject(expected);
    expect(deps.knownEndgameBoostRef.current).toBe(true);
  });

  it('WSだけで送られる外交・勢力の通知はサーバー履歴を開いても失わない', () => {
    const deps = createMockDeps();
    const event = {
      from_faction_id: 1, to_faction_id: 2, from_faction_name: '赤', to_faction_name: '青',
      id: 45, actor_user_id: 11,
    };
    processServerEvent({ ...event, type: 'ceasefire_proposed' }, deps);
    processServerEvent({ ...event, type: 'ceasefire_cancelled' }, deps);
    processServerEvent({ ...event, type: 'cession_proposed' }, deps);
    processServerEvent({ ...event, type: 'cession_cancelled', proposal_id: 45 }, deps);
    processServerEvent({ type: 'faction_extinct', faction_id: 2, faction_name: '青', destroyed_by_faction_id: 1 }, deps);
    processServerEvent({ type: 'faction_updated', faction_id: 1, name: '赤改', renamed_by_leader: true, actor_user_id: 11 }, deps);
    const calls = vi.mocked(deps.pushNotification).mock.calls;
    const rows = calls.map(([kind, title, message, , options], index) => ({
      id: String(index), kind, title, message, createdAt: new Date().toISOString(),
      localOnly: options?.localOnly, read: false,
    }));
    const { merged } = mergeServerNotifications(rows, [], { pruneMissingPersisted: true });
    expect(merged.map(n => n.title).sort()).toEqual([
      '停戦提案', '停戦提案取り下げ', '割譲提案', '割譲取り下げ', '勢力滅亡', '勢力名変更',
    ].sort());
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
    // 2. 併合成立（当事者向け通知イベントが DB 履歴と一致すること）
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
    processServerEvent(
      {
        type: 'cession_accepted_notice',
        proposal_id: 102,
        title: '併合成立',
        message: '「青国」が「自勢力」の領土（1500 マス）を割譲により併合し、メンバー 4 人が移籍しました',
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
        message: 'bob が「独立国」として分離独立し、「自勢力」と開戦しました',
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

  it.each([
    { faction_id: 2, queuedSeq: 11, expected: 2 },
    { faction_id: 1, queuedSeq: 10, expected: 1 },
    { faction_id: 1, queuedSeq: 11, expected: 0 },
  ])('追放通知は対象の所属と本人の取得順が一致した場合だけ反映する %j', ({ faction_id, queuedSeq, expected }) => {
    const deps = createMockDeps({ factionRoleVersionRef: { current: 0 } });
    deps.stateRef.current.user = createMockUser({ faction_id, auto_paint_enabled: true });
    deps.replayContextRef.current = {
      hasItemSeq: true, seqOverride: queuedSeq, userSeqAtStart: 10,
      userFetchStartMs: 200, diplomacyFetchStartMs: 200, preReloadFactionId: 1,
    };
    deps.replayItemQueuedAtRef.current = 200;
    processServerEvent({ type: 'faction_member_kicked', faction_id: 1, user_id: 10, faction_name: '元の勢力' }, deps);
    expect(deps.stateRef.current.user?.faction_id).toBe(expected);
    expect(deps.stateRef.current.user?.auto_paint_enabled).toBe(expected !== 0);
    expect(deps.factionRoleVersionRef?.current).toBe(expected === 0 ? 1 : 0);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledTimes(expected === 0 ? 3 : 0);
    expect(deps.pushNotification).toHaveBeenCalledOnce();
    if (expected !== 0) {
      expect(deps.setUser).not.toHaveBeenCalled();
    } else {
      const update = vi.mocked(deps.setUser).mock.calls[0][0];
      const joined = createMockUser({ faction_id: 2 });
      expect(typeof update === 'function' && update(joined)).toBe(joined);
      expect(deps.refreshMetadata).toHaveBeenCalledOnce();
    }
  });

  it('本人取得前の役職・方針イベントで再任後の権限や新しい通知を巻き戻さない', () => {
    const deps = createMockDeps({ factionRoleVersionRef: { current: 1 } });
    const user = createMockUser({
      faction_allow_auto_paint: true,
      permissions: { ...createMockUser().permissions, is_leader: false, is_vice_leader: true },
    });
    deps.stateRef.current.user = user;
    deps.replayContextRef.current = {
      seqOverride: 10, userFetchStartMs: 200, diplomacyFetchStartMs: 200, preReloadFactionId: 1,
    };
    deps.replayItemQueuedAtRef.current = 100;
    processServerEvent({
      type: 'faction_permissions_updated', faction_id: 1, user_id: user.id, is_vice_leader: false,
    }, deps);
    processServerEvent({
      type: 'faction_settings_updated', faction_id: 1, allow_auto_paint_changed: true, allow_auto_paint: false,
    }, deps);
    expect(deps.stateRef.current.user).toBe(user);
    expect(deps.factionRoleVersionRef?.current).toBe(1);
    expect(deps.setUser).not.toHaveBeenCalled();
    expect(deps.setCessionConfirm).not.toHaveBeenCalled();
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalled();
    expect(deps.pushNotification).toHaveBeenCalledTimes(2);
  });

  it('本人取得前の申請解消イベントを再生しても、再申請とその未読通知を消さない', () => {
    const deps = createMockDeps();
    deps.replayContextRef.current = {
      hasItemSeq: true, seqOverride: 3, userSeqAtStart: 4,
      userFetchStartMs: 200, diplomacyFetchStartMs: 200, preReloadFactionId: 0,
    };
    const applicant = createMockUser({
      faction_id: 0, outgoing_join_request_ids: { 1: 13 }, outgoing_join_request_faction_ids: [1],
      join_request_cooldowns: { 1: 999 },
    });
    deps.stateRef.current.user = applicant;
    processServerEvent({ type: 'faction_join_request_invalidated', reason: 'policy_changed', faction_id: 1 }, deps);
    expect(deps.stateRef.current.user).toBe(applicant);
    deps.stateRef.current.user = createMockUser({
      id: 20,
      incoming_join_requests: [{ id: 13, faction_id: 1, user_id: 10, username: 'alice', created_at: '2026' }],
    });
    processServerEvent({ type: 'faction_join_request_invalidated', reason: 'cancelled', faction_id: 1, user_id: 10 }, deps);
    processServerEvent({ type: 'faction_join_request_resolved', accepted: false, faction_id: 1, user_id: 10 }, deps);
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalled();
  });

  it('独立・併合後に元所属のイベントが遅れても新しい所属の通知や確認を一括解除しない', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ faction_id: 3 });
    processServerEvent({ type: 'faction_seceded', origin_faction_id: 1, faction_id: 3, leader_user_id: 10 }, deps);
    expect(deps.setCessionConfirm).not.toHaveBeenCalled();
    processServerEvent({
      type: 'cession_accepted', is_annexation: true, from_faction_id: 2, to_faction_id: 3,
      proposal_id: 555, transferred_member_uids: [10],
    }, deps);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('cession_offer', 555);
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('join_request');
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('ceasefire_offer');
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalledWith('cession_offer');
    const update = vi.mocked(deps.setPendingWar).mock.calls[0][0];
    const pending = { x: 1, y: 1, mode: 0 as const, colorId: 1, targetFactionId: 4, costAp: 1 };
    expect(typeof update === 'function' && update(pending)).toBe(pending);
  });

  it('独立戦争の同盟防衛通知を両順で照合し既読IDを維持する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = { ...deps.stateRef.current.user!, faction_id: 3 };
    const now = new Date().toISOString();
    const local: NotificationItem[] = [];
    deps.pushNotification = vi.fn((kind, title, message) => {
      local.push({ id: 'ws', kind, title, message, read: true, createdAt: now });
      return 'ws';
    });
    processServerEvent({ type: 'war_declared', attacker_faction_id: 2, defender_faction_id: 1,
      attacker_name: '保護B', defender_name: '宗主A', from_independence: true,
      attacker_allies: [], defender_allies: [3] }, deps);
    const row = { id: 55, kind: 'war' as const, title: '同盟国の防衛',
      message: '同盟国「宗主A」に対して保護国「保護B」が独立戦争を宣言しました。停戦中の相手を除き自動参戦します。',
      action_kind: null, action_target_id: null, read: false, created_at: now };
    const result = mergeServerNotifications(local, [row]);
    expect(result.merged).toHaveLength(1);
    expect(result.syncReadIds).toEqual([55]);
    expect(sameNotificationEvent(local[0], mergeServerNotifications([], [row]).merged[0])).toBe(true);
  });

  it('負債付き併合通知は独自ポイント単位を含めて履歴先着→WS・WS先着→既読→履歴の両順で1件に同期され既読が維持される', () => {
    const nowIso = new Date().toISOString();
    const debtMsg = '「青国」が「赤字国」の領土（120 マス）を割譲により併合し、メンバー 3 人が移籍しました（負債 -450💎 を継承）';
    const serverItem = {
      id: 901,
      kind: 'cession' as const,
      title: '併合成立',
      message: debtMsg,
      action_kind: null,
      action_target_id: null,
      read: false,
      created_at: nowIso,
    };

    // 1) WS先着 → 既読 → 履歴
    const wsFirstNotifs: NotificationItem[] = [];
    const deps1 = createMockDeps();
    deps1.pushNotification = vi.fn((kind, title, message, _tone, _opts) => {
      const id = `ws-${wsFirstNotifs.length + 1}`;
      wsFirstNotifs.push({
        id,
        kind: kind as NotificationItem['kind'],
        title,
        message,
        read: true, // WS 受信後にユーザーが既読化
        createdAt: nowIso,
      });
      return id;
    });
    processServerEvent(
      {
        type: 'cession_accepted',
        proposal_id: 201,
        from_faction_id: 2,
        to_faction_id: 3,
        from_faction_name: '赤字国',
        to_faction_name: '青国',
        mode: 'all',
        is_annexation: true,
        ceded_cells: 120,
        transferred_members: 3,
        actor_user_id: 30,
      },
      deps1
    );
    processServerEvent(
      {
        type: 'cession_accepted_notice',
        proposal_id: 201,
        title: '併合成立',
        message: debtMsg,
      },
      deps1
    );
    expect(wsFirstNotifs).toHaveLength(1);
    const mergedWsFirst = mergeServerNotifications(wsFirstNotifs, [serverItem]);
    expect(mergedWsFirst.merged).toHaveLength(1);
    expect(mergedWsFirst.merged[0].message).toBe(debtMsg);
    expect(mergedWsFirst.merged[0].read).toBe(true);
    expect(mergedWsFirst.syncReadIds).toEqual([901]);

    // 2) 履歴先着 → WS
    const histFirst = mergeServerNotifications([], [serverItem]).merged;
    expect(histFirst).toHaveLength(1);
    const wsArrived: NotificationItem[] = [];
    const deps2 = createMockDeps();
    deps2.pushNotification = vi.fn((kind, title, message) => {
      const id = 'ws-after-hist';
      wsArrived.push({
        id,
        kind: kind as NotificationItem['kind'],
        title,
        message,
        read: false,
        createdAt: nowIso,
      });
      return id;
    });
    processServerEvent(
      {
        type: 'cession_accepted_notice',
        proposal_id: 201,
        title: '併合成立',
        message: debtMsg,
      },
      deps2
    );
    const alreadyMerged = histFirst.some((n) => sameNotificationEvent(wsArrived[0], n));
    expect(alreadyMerged).toBe(true);
    const mergedHistFirst = alreadyMerged
      ? histFirst
      : mergeServerNotifications([...histFirst, ...wsArrived], [serverItem]).merged;
    expect(mergedHistFirst).toHaveLength(1);
    expect(mergedHistFirst[0].message).toBe(debtMsg);
    expect(mergedHistFirst[0].serverId).toBe(901);
  });

});

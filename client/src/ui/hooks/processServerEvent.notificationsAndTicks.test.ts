import { describe, expect, it, vi } from 'vitest';
import { SeasonStatus } from '../../shared/protocol';
import { processServerEvent } from './processServerEvent';
import { createMockDeps, createMockDiplomacy, createMockSeason, createMockUser } from './processServerEvent.testHelpers';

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

describe('processServerEvent (notifications & ticks)', () => {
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
      { pushTarget: false, localOnly: true }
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

  it('encirclement_collapsed は onEncirclementCollapsed を呼び出しログ再取得を重複させない', () => {
    const onEncirclementCollapsed = vi.fn();
    const deps = createMockDeps();
    deps.modalRef.current = 'logs';
    deps.onEncirclementCollapsed = onEncirclementCollapsed;

    const batches = [
      {
        victim_faction_id: 2,
        capturing_faction_id: 1,
        capturing_color_id: 4,
        captured_count: 2,
        cells: [
          [10, 10],
          [11, 10],
        ],
      },
    ];
    processServerEvent(
      {
        type: 'encirclement_collapsed',
        tick_number: 5,
        batches,
      },
      deps
    );
    expect(onEncirclementCollapsed).toHaveBeenCalledTimes(1);
    expect(onEncirclementCollapsed).toHaveBeenCalledWith(batches, 5);
    expect(deps.setLogsLiveSignal).not.toHaveBeenCalled();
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

  it.each(['ceasefire_cancelled', 'ceasefire_rejected'])('%s の遅延配信では旧案だけを終了する', type => {
    const cancelPendingDetail = vi.fn();
    const closeCeasefirePreview = vi.fn();
    const preview = { id: 2, from_faction_id: 2, to_faction_id: 1 };
    const deps = createMockDeps({ cancelPendingDetail, closeCeasefirePreview,
      ceasefirePreviewRef: { current: preview as never } });
    const event = { type, from_faction_id: 2, to_faction_id: 1 };
    processServerEvent(event, deps);
    expect(deps.scheduleDiplomacyRefreshNow).toHaveBeenCalled();
    expect(cancelPendingDetail).not.toHaveBeenCalled();
    expect(deps.markActionNotificationsRead).not.toHaveBeenCalled();
    processServerEvent({ ...event, proposal_id: 1 }, deps);
    expect(cancelPendingDetail).toHaveBeenCalledWith(1);
    expect(deps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 2, 1);
    expect(closeCeasefirePreview).not.toHaveBeenCalled();
    preview.id = 1;
    processServerEvent({ ...event, proposal_id: 1 }, deps);
    expect(closeCeasefirePreview).toHaveBeenCalledTimes(1);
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
    expect(targetDeps.markActionNotificationsRead).toHaveBeenCalledWith('ceasefire_offer', 1, 55);
    expect(targetDeps.pushNotification).toHaveBeenCalledWith(
      'ceasefire',
      '停戦提案取り下げ',
      '「赤国」が「青国」への停戦提案を取り下げました',
      'info',
      { pushTarget: false, localOnly: true }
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

  it('即時参戦先のない同盟国には開戦のみ案内する', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 30, faction_id: 3 });
    processServerEvent({
      type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 2,
      attacker_name: 'A', defender_name: 'B', attacker_allies: [], defender_allies: [], unavailable_allies: [3],
    }, deps);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war', '開戦のお知らせ', '「A」と「B」が開戦しました。現在は任意参戦できません。', 'info', { pushTarget: true }
    );
  });

  it('脱退直後の古い同盟一覧から参戦要請を作らない', () => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 30, faction_id: 3 });
    deps.stateRef.current.diplomacy.alliances = [
      { id: 1, name: '旧同盟', color_id: 0, members: [1, 3] },
    ];
    processServerEvent({ type: 'alliance_changed' }, deps);
    processServerEvent({
      type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 2,
      attacker_name: '攻撃側', defender_name: '防衛側',
      attacker_allies: [], defender_allies: [4],
    }, deps);
    expect(deps.pushNotification).not.toHaveBeenCalled();
  });

  it.each([false, true])('加盟直後の外交更新前でも開戦時の同盟通知を受け取る（分離独立 %s）', fromSecession => {
    const deps = createMockDeps();
    deps.stateRef.current.user = createMockUser({ id: 30, faction_id: 3 });
    deps.stateRef.current.diplomacy.alliances = [];
    processServerEvent({ type: 'alliance_changed' }, deps);
    processServerEvent({
      type: 'war_declared', attacker_faction_id: 1, defender_faction_id: 2,
      attacker_name: '攻撃側', defender_name: '防衛側', from_secession: fromSecession,
      attacker_allies: fromSecession ? [] : [3], defender_allies: fromSecession ? [3] : [],
    }, deps);
    expect(deps.pushNotification).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'war', fromSecession ? '同盟国の防衛' : '参戦要請', expect.any(String),
      fromSecession ? 'war' : 'info', { pushTarget: true }
    );
    expect(deps.scheduleDiplomacyRefreshNow).toHaveBeenCalled();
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

  it.each([0, 7, 30, undefined] as const)(
    '定期Tick（開幕分 %s）は通知・トーストを出さない',
    (minute) => {
      const deps = createMockDeps();
      if (minute !== undefined) {
        deps.stateRef.current.season.game_rules = { season_start_minute: minute } as SeasonStatus['game_rules'];
      }
      processServerEvent(
        {
          type: 'hourly_tick', tick_number: 8, is_manual: false,
          promoted_cores: 0, tick_interval_minutes: 60,
        },
        deps
      );
      expect(deps.pushNotification).not.toHaveBeenCalled();
      expect(deps.addToast).not.toHaveBeenCalled();
    }
  );

  it('auto_paint_executed は通知・トーストを出さない', () => {
    const deps = createMockDeps();
    processServerEvent(
      {
        type: 'auto_paint_executed',
        spent_ap: 10,
        painted_cells: 3,
        reinforced_cells: 1,
        recolored_cells: 2,
      },
      deps
    );
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.addToast).not.toHaveBeenCalled();
  });

  it('hourly_tick の手動種別と旧イベント互換を正しく扱う (Issue 9)', () => {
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

    // is_manual なしの旧イベントは定期Tickとして通知しない
    (deps.addToast as ReturnType<typeof vi.fn>).mockClear();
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
    expect(deps.pushNotification).not.toHaveBeenCalled();
    expect(deps.addToast).not.toHaveBeenCalled();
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

  it('protection_expired 受信時は listFactionsGenRef を進めて保護残Tickを0にする', () => {
    const deps = createMockDeps();
    deps.stateRef.current = {
      ...deps.stateRef.current,
      factions: [
        { id: 2, name: '新興勢力', protection_remaining_ticks: 3 } as never,
      ],
    };
    processServerEvent(
      { type: 'protection_expired', faction_id: 2, faction_name: '新興勢力' },
      deps
    );
    expect(deps.listFactionsGenRef.current).toBe(1);
    expect(deps.stateRef.current.factions[0].protection_remaining_ticks).toBe(0);
    expect(deps.scheduleListFactions).toHaveBeenCalledTimes(1);
  });

  it('hourly_tick で保護残Tickを減算するときは listFactionsGenRef を進め、該当なしなら進めない', () => {
    const depsNoProt = createMockDeps();
    depsNoProt.stateRef.current = {
      ...depsNoProt.stateRef.current,
      factions: [
        { id: 1, name: '既存勢力', protection_remaining_ticks: 0 } as never,
      ],
    };
    processServerEvent(
      { type: 'hourly_tick', tick_number: 6, promoted_cores: 0, encircled_captures: 0 },
      depsNoProt
    );
    expect(depsNoProt.listFactionsGenRef.current).toBe(0);

    const depsWithProt = createMockDeps();
    depsWithProt.stateRef.current = {
      ...depsWithProt.stateRef.current,
      factions: [
        { id: 2, name: '新興勢力', protection_remaining_ticks: 3 } as never,
      ],
    };
    processServerEvent(
      { type: 'hourly_tick', tick_number: 6, promoted_cores: 0, encircled_captures: 0 },
      depsWithProt
    );
    expect(depsWithProt.listFactionsGenRef.current).toBe(1);
    expect(depsWithProt.stateRef.current.factions[0].protection_remaining_ticks).toBe(2);
  });

  it('設立インターバル変更時だけ factionRefreshSeq を進め、無関係なルール変更では増やさない', () => {
    const baseRules = {
      max_layers: 5,
      secession_territory_min_pct: 25,
      secession_territory_max_pct: 75,
      secession_min_cluster: 100,
      secession_min_ticks: 30,
      secession_ap_cost: 500,
      faction_create_cooldown_ticks: 5,
      encirclement_capture_ticks: 3,
      alliance_max_members: 5,
      alliance_rejoin_cooldown_ticks: 10,
    };
    const setFactionRefreshSeq = vi.fn();
    const deps = createMockDeps({ setFactionRefreshSeq });
    deps.stateRef.current.season = {
      ...deps.stateRef.current.season,
      game_rules: baseRules,
    } as typeof deps.stateRef.current.season;

    // 無関係なルール変更（max_layers のみ）では増やさない
    processServerEvent(
      { type: 'rules_config_updated', game_rules: { ...baseRules, max_layers: 6 } },
      deps
    );
    expect(setFactionRefreshSeq).not.toHaveBeenCalled();

    for (const field of ['dev1_core_point_income', 'occupied_base_upkeep', 'point_settlement_interval_ticks']) {
      processServerEvent({ type: 'rules_config_updated', game_rules: { ...baseRules, [field]: 80 } }, deps);
      expect(setFactionRefreshSeq).toHaveBeenCalledTimes(1);
      setFactionRefreshSeq.mockClear();
    }

    // 設立インターバル 5 -> 0 では独立プレビュー再取得のためインクリメントする
    processServerEvent(
      { type: 'rules_config_updated', game_rules: { ...baseRules, faction_create_cooldown_ticks: 0 } },
      deps
    );
    expect(setFactionRefreshSeq).toHaveBeenCalledTimes(1);
  });

  it('保護国保有順位上限の変更時に外交情報の再取得をスケジュールする', () => {
    const baseRules = {
      max_layers: 5,
      secession_territory_min_pct: 25,
      secession_territory_max_pct: 75,
      secession_min_cluster: 100,
      secession_min_ticks: 30,
      secession_ap_cost: 500,
      faction_create_cooldown_ticks: 5,
      encirclement_capture_ticks: 3,
      alliance_max_members: 5,
      alliance_rejoin_cooldown_ticks: 10,
      protectorate_point_tribute_pct: 50,
      protectorate_max_subjects: 0,
      protectorate_suzerain_rank_limit: 5,
      protectorate_rejoin_cooldown_ticks: 6,
    };
    const scheduleJitteredDiplomacyRefresh = vi.fn();
    const deps = createMockDeps({
      scheduleJitteredDiplomacyRefresh,
    });
    deps.stateRef.current.diplomacy = {
      wars: [],
      ceasefire_proposals: [],
      truces: [],
      alliance_max_members: 5,
      alliance_rejoin_cooldown_ticks: 10,
      protectorate_point_tribute_pct: 50,
      protectorate_max_subjects: 0,
      protectorate_suzerain_rank_limit: 5,
      protectorate_rejoin_cooldown_ticks: 6,
    };

    processServerEvent(
      { type: 'rules_config_updated', game_rules: baseRules },
      deps
    );
    expect(scheduleJitteredDiplomacyRefresh).not.toHaveBeenCalled();

    processServerEvent(
      { type: 'rules_config_updated', game_rules: { ...baseRules, protectorate_suzerain_rank_limit: 0 } },
      deps
    );
    expect(scheduleJitteredDiplomacyRefresh).toHaveBeenCalledTimes(1);
  });

  it('hourly_tick で次回決算カウントダウンを更新し、定期Tickは通知せず手動Tickは要約トーストを表示する', () => {
    const pushNotification = vi.fn();
    const addToast = vi.fn();
    const updateSeasonState = vi.fn();
    const deps = createMockDeps({ pushNotification, addToast, updateSeasonState });
    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 10,
        promoted_cores: 2,
        encircled_captures: 1,
        supply_cut_abandons: 3,
        settled: true,
        point_settlement_elapsed_ticks: 0,
        next_point_settlement_in_ticks: 10,
      },
      deps
    );
    expect(pushNotification).not.toHaveBeenCalled();
    expect(addToast).not.toHaveBeenCalled();
    expect(updateSeasonState).toHaveBeenCalled();
    const updater = updateSeasonState.mock.calls[0][0];
    const next = updater({
      game_rules: { point_settlement_interval_ticks: 10 },
      point_settlement_elapsed_ticks: 9,
      next_point_settlement_in_ticks: 1,
    });
    expect(next.point_settlement_elapsed_ticks).toBe(0);
    expect(next.next_point_settlement_in_ticks).toBe(10);

    processServerEvent(
      {
        type: 'hourly_tick',
        tick_number: 11,
        is_manual: true,
        promoted_cores: 2,
        encircled_captures: 1,
        supply_cut_abandons: 3,
        settled: true,
      },
      deps
    );
    expect(pushNotification).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledTimes(1);
    expect(addToast).toHaveBeenCalledWith(
      '手動Tick (#11): AP配布・中核昇格 2マス・包囲陥落 1マス・補給切れ消滅 3マス・決算実施',
      'success'
    );
  });

  it('ceasefire_proposed の逆提案・条件要約・置換IDによるプレビュー終了と ceasefire_scheduled の has_terms を処理する', () => {
    const closeCeasefirePreview = vi.fn();
    const deps = createMockDeps({
      ceasefirePreviewRef: {
        current: {
          id: 50,
          from_faction_id: 2,
          to_faction_id: 1,
          expires_in: 5,
          effective_in: 15,
          created_at: '2026',
          is_scheduled: false,
          terms: [],
          can_accept: true,
          accept_block_reasons: [],
        },
      },
      closeCeasefirePreview,
    });
    processServerEvent(
      {
        type: 'ceasefire_proposed',
        id: 51,
        replaced_proposal_id: 50,
        from_faction_id: 2,
        to_faction_id: 1,
        from_faction_name: '青国',
        to_faction_name: '自勢力',
        has_terms: true,
        is_counter: true,
        terms_summary: '青国→自勢力 3マス割譲',
        actor_user_id: 99,
      },
      deps
    );
    expect(closeCeasefirePreview).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'ceasefire',
      '停戦の逆提案',
      '「青国」から停戦の逆提案が届きました（青国→自勢力 3マス割譲）',
      'info',
      expect.objectContaining({ pushTarget: true, actionKind: 'ceasefire_offer', actionTargetId: 2 })
    );

    closeCeasefirePreview.mockClear();
    deps.ceasefirePreviewRef!.current!.id = 51;
    processServerEvent(
      {
        type: 'ceasefire_scheduled',
        from_faction_id: 2,
        to_faction_id: 1,
        from_faction_name: '青国',
        to_faction_name: '自勢力',
        effective_in: 10,
        has_terms: true,
        actor_user_id: 99,
      },
      deps
    );
    expect(closeCeasefirePreview).toHaveBeenCalledTimes(1);
    expect(deps.pushNotification).toHaveBeenCalledWith(
      'ceasefire',
      '停戦予定',
      '「青国」と「自勢力」の条件付き停戦が決まりました。発効まであと 10 Tick は交戦が続き、発効時に条件を満たせない場合は不成立となります。',
      'success',
      expect.anything()
    );
  });
});

it.each([1, 2, 3])('自動APチャージの設定と発動で勢力%dの取得範囲を限定する', fid => {
  const deps = createMockDeps();
  deps.stateRef.current.user = createMockUser({ faction_id: fid, logout_id: 'token' });
  processServerEvent({ type: 'auto_ap_settings_updated', faction_id: 1 }, deps);
  expect(deps.setFactionRefreshSeq).toHaveBeenCalledTimes(fid === 1 ? 1 : 0);
  expect(deps.scheduleListFactions).not.toHaveBeenCalled();
  vi.mocked(deps.setFactionRefreshSeq).mockClear();
  processServerEvent({ type: 'hourly_tick', settled: false, auto_ap_charge_only: true, tick_number: 6 }, deps);
  processServerEvent({ type: 'faction_points_updated', faction_id: 1, affected_faction_ids: [1] }, deps);
  if (fid === 1) processServerEvent({ type: 'point_request_notice', history_only: true }, deps);
  expect(deps.setFactionRefreshSeq).toHaveBeenCalledTimes(fid === 1 ? 1 : 0);
  expect(deps.scheduleNotifReconnectFetch).toHaveBeenCalledTimes(fid === 1 ? 1 : 0);
  expect(deps.scheduleListFactions).toHaveBeenCalledTimes(1);
  expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenCalledWith(true);
  expect(deps.scheduleJitteredDiplomacyRefresh).not.toHaveBeenCalled();
  processServerEvent({ type: 'hourly_tick', settled: true, tick_number: 7 }, deps);
  expect(deps.scheduleJitteredMetadataRefresh).toHaveBeenLastCalledWith();
});

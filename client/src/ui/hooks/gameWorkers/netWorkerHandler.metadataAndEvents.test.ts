import { describe, expect, it, vi } from 'vitest';
import {
  STATUS_OK,
} from '../../../shared/protocol';
import {
  createNetWorkerMessageHandler,
  createServerEventDispatcher,
  type NetWorkerHandlerDeps,
} from './netWorkerHandler';
import { pendingSupportQuotas } from '../../../shared/diplomacy';
import * as sound from '../../../shared/sound';
import { makeDeps, SentActionItem } from './netWorkerHandler.testHelpers';

describe('netWorkerHandler (metadata & events)', () => {
  it.each([40, -8, 0, undefined])('決算通知の確定増減だけを一度表示する %s', delta => {
    const { deps } = makeDeps({ userInitializedRef: { current: true } });
    const cur = deps.params.stateRef.current;
    Object.assign(cur.season, { season_id: 1, map_generation: 3 });
    cur.factions[0].points = 100;
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const send = (map: number) => handler({ data: { type: 'serverEvent', wsGen: 3,
      event: { type: 'hourly_tick', season_id: 1, map_generation: map, tick_number: 10,
        settled: true, settlement_deltas: delta === undefined ? undefined : { 1: delta } },
    } } as MessageEvent);
    send(2);
    expect(deps.params.fxListRef.current).toHaveLength(0);
    send(3);
    expect(cur.factions[0].points).toBe(100);
    cur.factions = [...cur.factions];
    cur.factions[0].points = 140;
    send(3);
    cur.factions[0].points = 177;
    expect(deps.params.fxListRef.current).toHaveLength(1);
    expect(deps.params.fxListRef.current[0].amount).toBe(delta);
    if (delta === undefined) expect(deps.params.fxListRef.current[0].text).toBe('決算完了');
  });

  it('WS購読前の初期HTTP取得だけでは完了扱いにせず、初回tickSync後に一度同期し購読後発行済みだけ再利用する', () => {
    const wsSubscribedKeyRef = { current: null as string | null };
    const lastRefreshStartedSubscribedKeyRef = { current: null as string | null };
    const scheduleJitteredMetadataRefresh = vi.fn();
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsSubscribedKeyRef,
      lastRefreshStartedSubscribedKeyRef,
      inFlightRefreshRef: { current: null },
      lastRefreshAtRef: { current: Date.now() },
      knownSeasonIdRef: { current: 1 },
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: true },
      receivedInitialTickSyncWsGenRef: { current: null },
      userInitializedRef: { current: true },
      updateSeasonState: vi.fn(),
      hydrateNotificationsIfReady: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      clearSeasonNotificationsState: vi.fn(),
      scheduleJitteredMetadataRefresh,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. WS購読前の初期HTTP取得が直前に成功していても、初回 tickSync で再同期を予約する
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 1,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBe('1:1');
    expect(scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);

    // 2. 購読開始後に発行済み (1:1) かつ直近5秒以内なら初回同期で再利用する
    scheduleJitteredMetadataRefresh.mockClear();
    wsSubscribedKeyRef.current = null;
    lastRefreshStartedSubscribedKeyRef.current = '1:1';
    deps.params.lastRefreshAtRef.current = Date.now();
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 1,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(scheduleJitteredMetadataRefresh).not.toHaveBeenCalled();

    // 3. 新しい物理接続 (1:2) に切り替わったら旧接続の取得を再利用せず再同期する
    handler({
      data: { type: 'wsStatus', connected: true, wsGen: 1, wsConnSeq: 2 },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBeNull();
    handler({
      data: {
        type: 'tickSync',
        wsGen: 1,
        wsConnSeq: 2,
        phase: 'active',
        tickNumber: 10,
        ap: 0xffffffff,
        nextTickUnix: 1_700_000_000,
        seasonId: 1,
      },
    } as MessageEvent);
    expect(wsSubscribedKeyRef.current).toBe('1:2');
    expect(scheduleJitteredMetadataRefresh).toHaveBeenCalledTimes(1);
    Object.assign(deps.params.stateRef.current, {
      season: { phase: 'active', season_id: 1, tick_number: 10 },
    });
    handler({ data: {
      type: 'tickSync', wsGen: 1, wsConnSeq: 2, phase: 'active', tickNumber: 11,
      ap: 0xffffffff, nextTickUnix: 1_700_000_100, seasonId: 1,
    } } as MessageEvent);
    expect(scheduleJitteredMetadataRefresh).toHaveBeenLastCalledWith(true);
  });

  it('割譲確認中は第三国の奪取で再照会し、無関係な塗りでは再照会しない', () => {
    const refresh = vi.fn();
    const { deps } = makeDeps({
      scheduleAutoPaintSummaryRefreshRef: { current: refresh },
      ceasefirePreviewRef: { current: { from_faction_id: 1, to_faction_id: 2,
        terms: [{ kind: 'cession', active_spans: [[0,0,0]] }] } as never },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const change = (ids: number[]) => handler({ data: { type: 'dirtyRect', wsGen: 3,
      minX: 0, minY: 0, maxX: 0, maxY: 0, hasFactionChange: true, hasTerrainChange: false,
      changedFactionIds: ids, coreQuotaFactionIds: [] } } as MessageEvent);
    change([3,4]);
    expect(refresh).not.toHaveBeenCalled();
    change([1,3]);
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it('個人・同盟タブでは領有変更で勢力一覧を予約しない', () => {
    const scheduleListFactions = vi.fn();
    const rankingFactionsRef = { current: false };
    const { deps } = makeDeps({ modalRef: { current: 'ranking' }, rankingFactionsRef, scheduleListFactions });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    for (const subscribed of [false, true]) {
      rankingFactionsRef.current = subscribed;
      for (let i = 0; i < 12; i++) {
        handler({ data: { type: 'dirtyRect', wsGen: 3, minX: 0, minY: 0, maxX: 0, maxY: 0,
          hasFactionChange: true, changedFactionIds: [1], coreQuotaFactionIds: [] } } as MessageEvent);
      }
      expect(scheduleListFactions).toHaveBeenCalledTimes(subscribed ? 12 : 0);
    }
  });

  it('ゲスト閲覧では順位モーダル非表示中の他者塗りで勢力一覧を取得せず、順位表示中の領土所有者変更でのみ間引き再取得する', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: null as string | null };
    const { deps } = makeDeps({
      modalRef,
      rankingFactionsRef: { current: true },
      scheduleListFactions,
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: null,
          factions: [{ id: 1, name: '勢力A', color_id: 1, territory_count: 1, initial_core_used: 1 }] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 非表示中: ゲストなので勢力一覧を毎回は取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 順位表示中: 所有者変更なし (layers のみ変化) では取得しない
    modalRef.current = 'ranking';
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: false,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 順位表示中: 領土所有者変更ありで間引き再取得する
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
  });

  it('保護国タブ表示中は第三国同士の領土所有者変更でも勢力一覧を間引き再取得し、非表示時・所有者不変時は取得しない', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: 'faction' as string | null };
    const protectorateTabOpenRef = { current: false };
    const { deps } = makeDeps({
      modalRef,
      protectorateTabOpenRef,
      scheduleListFactions,
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: { faction_id: 1 },
          factions: [
            { id: 1, name: '自国', color_id: 1, territory_count: 10, initial_core_used: 5 },
            { id: 3, name: '第三国A', color_id: 3, territory_count: 12, initial_core_used: 5 },
            { id: 4, name: '第三国B', color_id: 4, territory_count: 8, initial_core_used: 5 },
          ] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 勢力モーダルの別タブ表示中: 自国以外の第三国同士の変更では取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 保護国タブ表示中: 所有者変更なしでは取得しない
    protectorateTabOpenRef.current = true;
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: false,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 保護国タブ表示中: 第三国同士の領土所有者変更で間引き再取得（fast=false でまとめる）
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3, 4],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
    expect(scheduleListFactions).toHaveBeenCalledWith();
  });

  it('保護国タブ・停戦条件モーダル表示中は盤面所有者変更や全量同期で boardSyncSeq 更新トリガを起動し、所有者不変時は起動しない', () => {
    const scheduleAutoPaintSummaryRefresh = vi.fn();
    const modalRef = { current: 'faction' as string | null };
    const protectorateTabOpenRef = { current: true };
    const ceasefireModalOpenRef = { current: false };
    const { deps } = makeDeps({
      modalRef,
      protectorateTabOpenRef,
      ceasefireModalOpenRef,
      scheduleAutoPaintSummaryRefreshRef: { current: scheduleAutoPaintSummaryRefresh },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 所有者不変の差分では不要な更新を起こさない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: false,
      },
    } as MessageEvent);
    expect(scheduleAutoPaintSummaryRefresh).not.toHaveBeenCalled();

    // 保護国タブ表示中の所有者変更で起動する
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1, 2],
      },
    } as MessageEvent);
    expect(scheduleAutoPaintSummaryRefresh).toHaveBeenCalledTimes(1);

    // 停戦条件モーダル表示中でも所有者変更で起動する
    protectorateTabOpenRef.current = false;
    modalRef.current = null;
    ceasefireModalOpenRef.current = true;
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1, 2],
      },
    } as MessageEvent);
    expect(scheduleAutoPaintSummaryRefresh).toHaveBeenCalledTimes(2);
  });

  it('支援OFF中の非同盟保護国の枠だけを再取得待ちにする', () => {
    const scheduleListFactions = vi.fn();
    const { deps } = makeDeps({ modalRef: { current: null }, scheduleListFactions, listFactionsGenRef: { current: 0 } });
    const ref = deps.params.stateRef;
    Object.assign(ref.current, {
      user: { faction_id: 1 }, multiSupport: false,
      factions: [{ id: 1, initial_core_used: 5 }, { id: 2, initial_core_used: 4 }, { id: 3, initial_core_used: 0 }],
      diplomacy: { wars: [], truces: [], protectorates: [{ id: 1, suzerain_faction_id: 1, protectorate_faction_id: 2 }] },
      season: { season_id: 1, game_rules: { initial_core_quota: 5 } },
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    for (const id of [3, 2, 2]) {
      handler({ data: { type: 'dirtyRect', wsGen: 3, minX: 0, minY: 0, maxX: 0, maxY: 0,
        hasFactionChange: true, coreQuotaFactionIds: [id], changedFactionIds: [id] } } as MessageEvent);
    }
    expect(pendingSupportQuotas.get(ref)).toEqual(new Set([2]));
    expect(scheduleListFactions).not.toHaveBeenCalled();
  });

  it('自勢力の初期中核枠が0でも支援先の枠が残っている盤面差分では勢力一覧を再取得し、無関係勢力や枠0同盟国では連発しない', () => {
    const scheduleListFactions = vi.fn();
    const state = {
      boardWidth: 4,
      boardHeight: 4,
      user: { faction_id: 1 },
      multiSupport: true,
      factions: [
        { id: 1, name: 'A', color_id: 1, territory_count: 1, initial_core_used: 5 },
        { id: 2, name: 'B', color_id: 2, territory_count: 1, initial_core_used: 4 },
        { id: 3, name: 'C', color_id: 3, territory_count: 1, initial_core_used: 0 },
      ] as never,
      diplomacy: {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [{ id: 10, members: [1, 2] }],
        alliance_invites: [],
      },
      season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
    };
    const { deps } = makeDeps({
      modalRef: { current: null },
      scheduleListFactions,
      stateRef: { current: state } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 無関係な勢力 C の差分では再取得しない
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 支援先 B (枠残り 1) の差分では再取得する
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);

    // 同期後に B の枠も 0 になれば、以後の B の差分では再取得しない
    state.factions = [
      { id: 1, name: 'A', color_id: 1, territory_count: 1, initial_core_used: 5 },
      { id: 2, name: 'B', color_id: 2, territory_count: 1, initial_core_used: 5 },
      { id: 3, name: 'C', color_id: 3, territory_count: 1, initial_core_used: 0 },
    ] as never;
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);
  });

  it('非中核喪失では追加GETを行わず、中核獲得・上限超過・ランキング表示・非SABで適切に再取得する', () => {
    const scheduleListFactions = vi.fn();
    const modalRef = { current: null as string | null };
    const state = {
      boardWidth: 4,
      boardHeight: 4,
      user: { faction_id: 1 },
      multiSupport: true,
      factions: [
        { id: 1, name: 'A', color_id: 1, territory_count: 2, initial_core_used: 4 },
        { id: 2, name: 'B', color_id: 2, territory_count: 2, initial_core_used: 4 },
      ] as never,
      diplomacy: {
        wars: [],
        truces: [],
        ceasefire_proposals: [],
        alliances: [{ id: 10, members: [1, 2] }],
        alliance_invites: [],
      },
      season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
    };
    const { deps } = makeDeps({
      modalRef: modalRef as never,
      rankingFactionsRef: { current: true },
      scheduleListFactions,
      stateRef: { current: state } as never,
    });
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 非中核喪失: changedFactionIds に自勢力・同盟が入っても coreQuotaFactionIds が空なら GET なし
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [1, 2],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).not.toHaveBeenCalled();

    // 実際の枠 1->0 や中核復活からの連鎖昇格: coreQuotaFactionIds=[2] で再取得
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [2],
        coreQuotaFactionIds: [2],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(1);

    // 上限超過 (null) は安全側で再取得
    handler({
      data: {
        type: 'dirtyRect',
        wsGen: 3,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        hasFactionChange: true,
        changedFactionIds: [3],
        coreQuotaFactionIds: null,
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(2);

    // 非SAB (dirtyRectFallback) でも非中核喪失は追加GETなし
    handler({
      data: {
        type: 'dirtyRectFallback',
        wsGen: 3,
        boardWidth: 4,
        boardHeight: 4,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        count: 1,
        patchBytes: new ArrayBuffer(16),
        hasFactionChange: true,
        changedFactionIds: [1],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(2);

    // ランキング表示中は非中核喪失でも更新を維持
    modalRef.current = 'ranking';
    handler({
      data: {
        type: 'dirtyRectFallback',
        wsGen: 3,
        boardWidth: 4,
        boardHeight: 4,
        minX: 0,
        minY: 0,
        maxX: 0,
        maxY: 0,
        count: 1,
        patchBytes: new ArrayBuffer(16),
        hasFactionChange: true,
        changedFactionIds: [1],
        coreQuotaFactionIds: [],
      },
    } as MessageEvent);
    expect(scheduleListFactions).toHaveBeenCalledTimes(3);
  });

  it('他タブAの集約待ち旧通知より先に自タブBの後発操作が成功しても巻き戻らず、確定版逆転や版なし応答も安全に処理する', () => {
    const syncUserAp = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const { deps } = makeDeps({
      syncUserAp,
      scheduleUserRefresh,
      userInitializedRef: { current: true },
      requestOverlayRedrawRef: { current: vi.fn() },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      stateRef: {
        current: {
          boardWidth: 4,
          boardHeight: 4,
          user: { id: 1, logout_id: 'sess-1', faction_id: 1, ap: 50 },
          factions: [{ id: 1, name: '勢力A', color_id: 1, territory_count: 1, initial_core_used: 1 }] as never,
          diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
          season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
        },
      } as never,
    });
    const processServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    // 1. タブBの後発操作が ap_version=2 (ap=48) で先に成功
    deps.params.sentActionQueueRef.current.push({
      id: 1, x: 1, y: 1, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 48, targetFaction: 0, costAp: 1, wsGen: 3, apVersion: 2 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(48);

    // 2. タブAの集約待ち旧通知 ap_version=1 (ap=49) が後から到着 -> 無視され 49 に巻き戻らない
    syncUserAp.mockClear();
    handler({
      data: { type: 'serverEvent', event: { type: 'ap_synced', ap: 49, ap_version: 1 }, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 3. 確定後の通知保存待ちで応答順が逆転: 先に ap_synced(v5, ap=45) が届き、後から旧 actionResult(v4, ap=47) が到着 -> 47 で上書きしない
    handler({
      data: { type: 'serverEvent', event: { type: 'ap_synced', ap: 45, ap_version: 5 }, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(45);
    syncUserAp.mockClear();

    deps.params.sentActionQueueRef.current.push({
      id: 2, x: 2, y: 2, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 47, targetFaction: 0, costAp: 1, wsGen: 3, apVersion: 4 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 4. 互換性: 版なしの actionResult が届き順序不明な場合は上書きせず /me 再照合へ寄せる
    scheduleUserRefresh.mockClear();
    deps.params.sentActionQueueRef.current.push({
      id: 3, x: 3, y: 3, mode: 0, colorId: 1, costAp: 1, costKnown: true,
    });
    handler({
      data: { type: 'actionResult', status: STATUS_OK, ap: 46, targetFaction: 0, costAp: 1, wsGen: 3 },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('conn_idのみの旧ws_session_readyと明示的ゲストnull・本当のセッション交替を区別する', () => {
    const addToast = vi.fn();
    const scheduleUserRefresh = vi.fn();
    const wsAuthIdentityRef = { current: null as { wsGen: number; userId: number | null; logoutId: string | null; unverifiedLegacy?: boolean } | null };
    const wsSessionIdentityRef = { current: null as { wsGen: number; wsConnSeq: number | null; userId: number | null; logoutId: string | null } | null };
    const boardSyncedRef = { current: false };
    const boardSyncConnSeqRef = { current: null as number | null };
    const stateRef = {
      current: {
        user: { id: 1, logout_id: 'sess-1', faction_id: 2, permissions: {} } as { id: number; logout_id?: string; faction_id: number; permissions: Record<string, boolean> } | null,
        season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
      },
    };
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsAuthIdentityRef,
      wsSessionIdentityRef,
      boardSyncedRef,
      boardSyncConnSeqRef,
      userInitializedRef: { current: true },
      addToast,
      scheduleUserRefresh,
      stateRef: stateRef as never,
    });
    const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

    // 1. conn_id のみの旧応答 + ログイン済み画面 -> unverifiedLegacy として操作不可を維持し /me 再照合ループを起こさず互換性案内を出す
    handler({
      data: { type: 'serverEvent', event: { type: 'ws_session_ready', conn_id: 10 }, wsGen: 1, wsConnSeq: 1 },
    } as MessageEvent);
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 },
    } as MessageEvent);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null, unverifiedLegacy: true });
    expect(wsSessionIdentityRef.current).toBeNull();
    expect(boardSyncedRef.current).toBe(false);
    expect(scheduleUserRefresh).not.toHaveBeenCalled();
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('互換性'), 'error');

    // 2. 現行ゲスト (user_id: null, logout_id: null) + ゲスト画面 -> 正常に操作同期できる
    stateRef.current.user = null;
    addToast.mockClear();
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ws_session_ready', conn_id: 11, user_id: null, logout_id: null },
        wsGen: 1,
        wsConnSeq: 2,
      },
    } as MessageEvent);
    handler({
      data: { type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 2 },
    } as MessageEvent);
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null });
    expect(boardSyncedRef.current).toBe(true);
    expect(scheduleUserRefresh).not.toHaveBeenCalled();
    expect(addToast).not.toHaveBeenCalled();

    // 3. 本当のセッション交替 (ゲスト画面にログイン済み WS が来た) -> 操作停止して /me 再照合を予約
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ws_session_ready', conn_id: 12, user_id: 9, logout_id: 'sess-9' },
        wsGen: 1,
        wsConnSeq: 3,
      },
    } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
  });

  it('本人未確定のまま session_revoked を受信したら wsAuthIdentityRef/wsSessionIdentityRef を揃え、旧 /me と保留イベントを無効化して /me を再取得する', () => {
    const wsAuthIdentityRef = {
      current: { wsGen: 1, userId: 7, logoutId: 'sess-old' } as {
        wsGen: number;
        userId: number | null;
        logoutId: string | null;
        unverifiedLegacy?: boolean;
      } | null,
    };
    const wsSessionIdentityRef = {
      current: { wsGen: 1, wsConnSeq: 1, userId: 7, logoutId: 'sess-old' } as {
        wsGen: number;
        wsConnSeq: number | null;
        userId: number | null;
        logoutId: string | null;
      } | null,
    };
    const userGenRef = { current: 1 };
    const pendingUserEventsRef = {
      current: [{ event: { type: 'ap_granted', amount: 10 }, wsGen: 1, queuedAtMs: 1 }] as unknown[],
    };
    const scheduleUserRefresh = vi.fn();
    const resetPrivateStateOnAuthLoss = vi.fn();
    const stateRef = {
      current: {
        boardWidth: 4,
        boardHeight: 4,
        user: null,
        season: { season_id: 1, phase: 'active', game_rules: { initial_core_quota: 5 } } as never,
      },
    };
    const { deps } = makeDeps({
      wsGenRef: { current: 1 },
      wsAuthIdentityRef,
      wsSessionIdentityRef,
      userGenRef,
      pendingUserEventsRef: pendingUserEventsRef as never,
      userInitializedRef: { current: false },
      scheduleUserRefresh,
      resetPrivateStateOnAuthLoss,
      requestOverlayRedrawRef: { current: vi.fn() },
      stateRef: stateRef as never,
    });
    const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'session_revoked' },
        wsGen: 1,
        wsConnSeq: 1,
      },
    } as MessageEvent);

    // WS 側の本人参照が両方ゲストへ揃い、旧 /me 世代と保留イベントが無効化され、最新 /me 再取得が予約される
    expect(wsAuthIdentityRef.current).toEqual({ wsGen: 1, userId: null, logoutId: null });
    expect(wsSessionIdentityRef.current).toEqual({
      wsGen: 1,
      wsConnSeq: 1,
      userId: null,
      logoutId: null,
    });
    expect(userGenRef.current).toBe(2);
    expect(pendingUserEventsRef.current).toEqual([]);
    expect(scheduleUserRefresh).toHaveBeenCalledTimes(1);
    expect(resetPrivateStateOnAuthLoss).not.toHaveBeenCalled();
  });

  it('同一Tickで滅亡→包囲陥落の順に届いた本人へ被害側の -N 演出を出し、別ユーザー・別Tick・セッション切替では旧所属を流用しない', () => {
    const siegeFxListRef = { current: [] as Array<{ label?: string; isVictim?: boolean }> };
    const { deps } = makeDeps({
      siegeFxListRef: siegeFxListRef as never,
      factionMapRef: { current: new Map([[1, { id: 1, name: '包囲国', color_id: 4 }]]) } as never,
    });
    const params = deps.params;
    params.stateRef.current = {
      ...params.stateRef.current,
      boardWidth: 32,
      boardHeight: 32,
      user: {
        id: 2,
        logout_id: 'sess-a',
        faction_id: 2,
        ap: 10,
        permissions: {
          is_leader: true,
          is_vice_leader: false,
          can_declare_war: true,
          can_ceasefire: true,
          can_recolor: true,
        },
      } as never,
      season: { season_id: 7, game_rules: { initial_core_quota: 500 } } as never,
      diplomacy: { wars: [], ceasefire_proposals: [], truces: [], cession_proposals: [] },
    };
    const extraDeps = {
      ...deps,
      renderer: {
        ...deps.renderer,
        getCssSize: () => ({ width: 400, height: 300 }),
        camera: { cx: 10, cy: 10, zoom: 10 },
      },
      params: {
        ...params,
        markActionNotificationsRead: vi.fn(),
        setUser: vi.fn(),
        setDiplomacy: vi.fn(),
        setFactions: vi.fn(),
        setPinnedFactionId: vi.fn(),
        setFactionRefreshSeq: vi.fn(),
        scheduleUserRefresh: vi.fn(),
        scheduleListFactions: vi.fn(),
        scheduleJitteredMetadataRefresh: vi.fn(),
        scheduleJitteredDiplomacyRefresh: vi.fn(),
        pushNotification: vi.fn(),
        clearToasts: vi.fn(),
        resetPrivateStateOnAuthLoss: vi.fn(),
        setHighlightedLogArea: vi.fn(),
        requestOverlayRedrawRef: { current: vi.fn() },
        replayContextRef: { current: null },
        listFactionsGenRef: { current: 0 },
        diplomacyGenRef: { current: 0 },
        setCessionPreview: vi.fn(),
        setCessionConfirm: vi.fn(),
        cessionPreviewRef: { current: null },
        factionRoleVersionRef: { current: 0 },
        recentSelfAcceptedCeasefireRef: { current: [] },
        resolvedJoinReqSeqRef: { current: new Map() },
        joinPermRevokedSeqRef: { current: 0 },
        notifSeqRef: { current: 0 },
        appliedDiplomacySeqRef: { current: 0 },
      },
    } as unknown as NetWorkerHandlerDeps;

    const dispatch = createServerEventDispatcher(extraDeps);

    // 1. 滅亡イベントで本人の faction_id が 0 へクリアされる
    dispatch({
      type: 'faction_extinct',
      tick_number: 5,
      faction_id: 2,
      faction_name: '被包囲国',
      reason: 'no_territory',
      destroyed_by_faction_id: 1,
      destroyed_by_faction_name: '包囲国',
    });
    expect(params.stateRef.current.user?.faction_id).toBe(0);

    // 2. 同一Tick(5)・同一ユーザー・同一セッションで包囲陥落が届く -> 被害側 -N
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 5,
      batches: [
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
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(true);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落 -2');

    // 3. 別Tick(6) では旧所属を流用しない
    siegeFxListRef.current = [];
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 6,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(false);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落! +1');

    // 4. セッション切替後(logout_id 変更) は同一Tick(5) でも旧所属を流用しない
    params.stateRef.current = {
      ...params.stateRef.current,
      user: { ...params.stateRef.current.user!, faction_id: 2, logout_id: 'sess-b' },
    };
    dispatch({
      type: 'faction_extinct',
      tick_number: 5,
      faction_id: 2,
      faction_name: '被包囲国',
      reason: 'no_territory',
    });
    params.stateRef.current = {
      ...params.stateRef.current,
      user: { ...params.stateRef.current.user!, logout_id: 'sess-c' },
    };
    siegeFxListRef.current = [];
    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 5,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(1);
    expect(siegeFxListRef.current[0].isVictim).toBe(false);
    expect(siegeFxListRef.current[0].label).toBe('包囲陥落! +1');
  });

  it('タイムラプス再生中に届いた遅延 encirclement_collapsed は演出を追加せず破棄する', () => {
    const siegeFxListRef = { current: [] as unknown[] };
    const { deps } = makeDeps({
      siegeFxListRef: siegeFxListRef as never,
      timelapseModeRef: { current: true },
      factionMapRef: { current: new Map() } as never,
    });
    const params = deps.params;
    params.stateRef.current = {
      ...params.stateRef.current,
      boardWidth: 32,
      boardHeight: 32,
    };
    const dispatch = createServerEventDispatcher({
      ...deps,
      renderer: {
        ...deps.renderer,
        getCssSize: () => ({ width: 400, height: 300 }),
        camera: { cx: 10, cy: 10, zoom: 10 },
      },
      params: { ...params, setHighlightedLogArea: vi.fn(), requestOverlayRedrawRef: { current: vi.fn() } },
    } as unknown as NetWorkerHandlerDeps);

    dispatch({
      type: 'encirclement_collapsed',
      tick_number: 8,
      batches: [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 1,
          cells: [[10, 10]],
        },
      ],
    });
    expect(siegeFxListRef.current).toHaveLength(0);
  });

  it('STATUS_OK はタイムラプス中・旧表示世代で波紋/AP表示/音を抑制し、FIFOとAP同期を維持する', () => {
    const paintSpy = vi.spyOn(sound, 'playPaintSound').mockImplementation(() => {});
    const recolorSpy = vi.spyOn(sound, 'playRecolorSound').mockImplementation(() => {});
    try {
      const fxListRef = { current: [] as Array<{ x: number; y: number; text: string; color: string; startedAt: number }> };
      const sentActionQueueRef = { current: [] as SentActionItem[] };
      const timelapseModeRef = { current: false };
      const liveViewGenRef = { current: 1 };
      const syncUserAp = vi.fn();
      const { deps } = makeDeps({
        fxListRef,
        sentActionQueueRef,
        timelapseModeRef,
        liveViewGenRef,
        syncUserAp,
      });
      const requestRender = deps.renderer.requestRender as ReturnType<typeof vi.fn>;
      const handler = createNetWorkerMessageHandler(deps, createServerEventDispatcher(deps));

      // 1. ライブ中・同世代の成功応答 → 波紋・音・AP同期すべて実行
      sentActionQueueRef.current.push({
        id: 1,
        x: 1,
        y: 2,
        mode: 0,
        colorId: 1,
        costAp: 5,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 45,
          costAp: 5,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(45);
      expect(fxListRef.current).toHaveLength(1);
      expect(fxListRef.current[0].text).toBe('-5 AP');
      expect(paintSpy).toHaveBeenCalledTimes(1);
      expect(requestRender).toHaveBeenCalledTimes(1);

      // 2. タイムラプス入室 → 遅延成功到着 → FIFO・AP同期のみ、波紋/音/再描画なし
      paintSpy.mockClear();
      recolorSpy.mockClear();
      requestRender.mockClear();
      fxListRef.current.length = 0;
      timelapseModeRef.current = true;
      liveViewGenRef.current = 2;
      sentActionQueueRef.current.push({
        id: 2,
        x: 2,
        y: 2,
        mode: 0,
        colorId: 1,
        costAp: 4,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 4,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(0);
      expect(paintSpy).not.toHaveBeenCalled();
      expect(recolorSpy).not.toHaveBeenCalled();
      expect(requestRender).not.toHaveBeenCalled();

      // 3. ライブ復帰 → 旧世代(liveViewGen=1)の遅延成功 → FIFO・AP同期のみ、波紋/音/再描画なし
      timelapseModeRef.current = false;
      sentActionQueueRef.current.push({
        id: 3,
        x: 3,
        y: 2,
        mode: 1,
        colorId: 2,
        costAp: 0,
        costKnown: true,
        liveViewGen: 1,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 0,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(0);
      expect(paintSpy).not.toHaveBeenCalled();
      expect(recolorSpy).not.toHaveBeenCalled();
      expect(requestRender).not.toHaveBeenCalled();

      // 4. ライブ復帰 → 新規世代(liveViewGen=2)の成功 → 波紋・音・再描画・AP同期すべて実行
      sentActionQueueRef.current.push({
        id: 4,
        x: 3,
        y: 3,
        mode: 1,
        colorId: 3,
        costAp: 0,
        costKnown: true,
        liveViewGen: 2,
      });
      handler({
        data: {
          type: 'actionResult',
          status: STATUS_OK,
          ap: 41,
          costAp: 0,
          wsGen: 3,
          wsConnSeq: 1,
        },
      } as MessageEvent);
      expect(sentActionQueueRef.current).toHaveLength(0);
      expect(syncUserAp).toHaveBeenLastCalledWith(41);
      expect(fxListRef.current).toHaveLength(1);
      expect(recolorSpy).toHaveBeenCalledTimes(1);
      expect(requestRender).toHaveBeenCalledTimes(1);
    } finally {
      paintSpy.mockRestore();
      recolorSpy.mockRestore();
    }
  });

  it('自動塗りモーダル表示中は編集中対象Refとの交差で集計更新を判定し、範囲外は無視・取得不能時は安全側で更新する', () => {
    const scheduleSummary = vi.fn();
    const modalTargetsRef = {
      current: {
        rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], // 保存済みA
        cells: [{ x: 30, y: 30 }], // 未保存で追加された離れた対象B
      } as { rects: { x1: number; y1: number; x2: number; y2: number }[]; cells: { x: number; y: number }[] } | null,
    };
    const { deps } = makeDeps({
      scheduleAutoPaintSummaryRefreshRef: { current: scheduleSummary },
      autoPaintModalTargetsRef: modalTargetsRef,
      modalRef: { current: 'autopaint' },
    });
    deps.params.stateRef.current.user = {
      ...deps.params.stateRef.current.user!,
      auto_paint_targets: { rects: [{ x1: 1, y1: 1, x2: 2, y2: 2 }], cells: [] },
    };
    const handler = createNetWorkerMessageHandler(deps, vi.fn());

    // 1. 保存済みAと編集中Bの両方の外 → 再集計しない
    handler({
      data: {
        type: 'dirtyRect',
        minX: 10,
        minY: 10,
        maxX: 12,
        maxY: 12,
        dirtyRects: [{ minX: 10, minY: 10, maxX: 12, maxY: 12 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(0);

    // 2. 未保存対象Bだけに重ね塗り差分（hasFactionChange: false）が来た → 再集計する
    handler({
      data: {
        type: 'dirtyRect',
        minX: 30,
        minY: 30,
        maxX: 30,
        maxY: 30,
        dirtyRects: [{ minX: 30, minY: 30, maxX: 30, maxY: 30 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(1);

    // 3. モーダルの現在対象を取得できない場合（null） → 安全側で再集計する
    modalTargetsRef.current = null;
    handler({
      data: {
        type: 'dirtyRect',
        minX: 10,
        minY: 10,
        maxX: 10,
        maxY: 10,
        dirtyRects: [{ minX: 10, minY: 10, maxX: 10, maxY: 10 }],
        hasFactionChange: false,
        hasTerritoryLogChange: false,
      },
    } as MessageEvent);
    expect(scheduleSummary).toHaveBeenCalledTimes(2);
  });

  it('登録後の版付き ap_synced が初回同期より先着しても後着しても確定済み AP を巻き戻さない', () => {
    const syncUserAp = vi.fn();
    const lastServerApSyncVersionRef = { current: 0 };
    const { deps } = makeDeps({
      wsGenRef: { current: 3 },
      userInitializedRef: { current: true },
      sentActionQueueRef: { current: [] },
      apVersionRef: { current: 0 },
      replayContextRef: { current: null },
      replayItemQueuedAtRef: { current: 0 },
      requestOverlayRedrawRef: { current: vi.fn() },
      receivedInitialTickSyncWsGenRef: { current: -1 },
      knownSeasonIdRef: { current: 1 },
      seasonStatusGenRef: { current: 0 },
      seasonInitializedRef: { current: false },
      inFlightRefreshRef: { current: null },
      lastRefreshAtRef: { current: 0 },
      hydrateNotificationsIfReady: vi.fn(),
      syncPhaseAndNotify: vi.fn(),
      updateSeasonState: vi.fn(),
      scheduleJitteredMetadataRefresh: vi.fn(),
      modalRef: { current: null },
      syncUserAp,
    });
    deps.lastServerApSyncVersionRef = lastServerApSyncVersionRef;
    const processServerEvent = createServerEventDispatcher(deps);
    const handler = createNetWorkerMessageHandler(deps, processServerEvent);

    // 1. 先着: 登録後の更新 (ap=80, ap_version=5) が先に届く
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 80, ap_version: 5 },
        wsGen: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(80);

    // 遅れて届いた初回 ap_synced (ap=90, ap_version=4) および版なし tickSync (ap=100) は無視される
    syncUserAp.mockClear();
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 90, ap_version: 4 },
        wsGen: 3,
      },
    } as MessageEvent);
    handler({
      data: {
        type: 'tickSync',
        phase: 1,
        tickNumber: 1,
        ap: 100,
        nextTickUnix: 0,
        seasonId: 1,
        wsGen: 3,
        wsConnSeq: 1,
      },
    } as MessageEvent);
    expect(syncUserAp).not.toHaveBeenCalled();

    // 2. 後着: 新しい版 (ap=75, ap_version=6) が後から届くと反映される
    handler({
      data: {
        type: 'serverEvent',
        event: { type: 'ap_synced', ap: 75, ap_version: 6 },
        wsGen: 3,
      },
    } as MessageEvent);
    expect(syncUserAp).toHaveBeenLastCalledWith(75);
  });
});

import { options, render } from 'preact';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { Alliance, FactionSummary, PlayerRankingEntry, SeasonPhase } from '../../shared/protocol';
import { FakeDocument, FakeHTMLElement, FakeNode } from '../testFakeDom';
import { RankingModal } from './RankingModal';

vi.mock('../useModalFocusTrap', () => ({
  useModalFocusTrap: () => {},
}));

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makePlayer(userId: number, username: string, paintedCount: number): PlayerRankingEntry {
  return {
    user_id: userId,
    username,
    painted_count: paintedCount,
    faction_id: 1,
    faction_name: '青葉藩',
    faction_color_id: 2,
  };
}

type Rankings = Awaited<ReturnType<typeof api.getAllianceRankings>>;
function rankings(factions: FactionSummary[], alliances: Alliance[], season_id = 1, map_generation = 0): Rankings {
  return { factions, alliances, season_id, map_generation };
}

const SAMPLE_FACTIONS: FactionSummary[] = [
  {
    ranking_alliance_id: null, id: 1,
    name: '青葉藩',
    color_id: 2,
    leader_user_id: 1,
    leader_name: 'Alice',
    initial_core_used: 1,
    territory_count: 10,
    core_count: 1,
    member_count: 2,
  },
];

describe('RankingModal', () => {
  let fakeDoc: FakeDocument;
  let fakeWin: {
    setInterval: typeof globalThis.setInterval;
    clearInterval: typeof globalThis.clearInterval;
  };
  let container: FakeHTMLElement;
  let rafQueue: Array<() => void>;
  let prevRaf: typeof options.requestAnimationFrame;

  // Preact のデフォルト debounceRendering (マイクロタスク) と rAF キューを仮想タイマー下で確実に消化する
  const flushEffects = async () => {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve();
    }
    while (rafQueue.length > 0) {
      const batch = rafQueue.splice(0, rafQueue.length);
      for (const cb of batch) cb();
      for (let i = 0; i < 6; i += 1) {
        await Promise.resolve();
      }
    }
  };

  const renderModal = (
    props: {
      onFactionSubscription?: (active: boolean) => void;
      factionState?: 'waiting' | 'failed' | 'ready' | 'stale';
      factions?: FactionSummary[];
      phase?: SeasonPhase;
      seasonId?: number;
      apiSeasonId?: number;
      mapGeneration?: number;
      pointUnit?: string;
    } = {}
  ) => {
    render(
      <RankingModal
        onFactionSubscription={props.onFactionSubscription}
        factionState={props.factionState}
        factions={props.factions ?? SAMPLE_FACTIONS}
        phase={props.phase ?? 'active'}
        seasonId={props.seasonId ?? 1}
        apiSeasonId={props.apiSeasonId}
        mapGeneration={props.mapGeneration}
        pointUnit={props.pointUnit}
        onClose={() => {}}
      />,
      container as unknown as Element
    );
  };

  it('未取得・失敗時は空の勢力ランキングを確定表示しない', () => {
    for (const factionState of ['waiting', 'failed', 'ready', 'stale'] as const) {
      renderModal({ factions: [], factionState });
      expect(container.textContent.includes('まだ勢力が登録されていません')).toBe(
        factionState === 'ready' || factionState === 'stale');
      if (factionState === 'stale') expect(container.textContent).toContain('前回取得');
    }
  });

  const clickTab = async (label: string) => {
    const btn = container.findButtons().find((b) => b.textContent === label);
    expect(btn).toBeDefined();
    btn!.click();
    await flushEffects();
  };

  const clickPlayersTab = () => clickTab('プレイヤー');
  const clickAlliancesTab = () => clickTab('同盟');

  beforeEach(() => {
    vi.useFakeTimers();
    fakeDoc = new FakeDocument();
    fakeWin = {
      setInterval: (...args) => globalThis.setInterval(...args),
      clearInterval: (id) => globalThis.clearInterval(id),
    };
    container = fakeDoc.createElement('div');
    fakeDoc.body.appendChild(container);

    rafQueue = [];
    prevRaf = options.requestAnimationFrame;
    options.requestAnimationFrame = (cb) => {
      rafQueue.push(cb);
    };

    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', fakeWin);
    vi.stubGlobal('HTMLElement', FakeHTMLElement);
  });

  afterEach(() => {
    render(null, container as unknown as Element);
    options.requestAnimationFrame = prevRaf;
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('同一シーズンの再生成をまたいだ個人・同盟一覧を採用しない', async () => {
    const next = Object.assign([makePlayer(2, 'NewUser', 22)], { boardGeneration: '1:1' });
    vi.spyOn(api, 'getPlayerRankings')
      .mockResolvedValueOnce(Object.assign([makePlayer(1, 'OldUser', 11)], { boardGeneration: '1:0' }))
      .mockResolvedValue(next);
    vi.spyOn(api, 'getAllianceRankings').mockResolvedValue(rankings([], [], 1, 2));
    renderModal({ mapGeneration: 0 });
    await flushEffects();
    await clickPlayersTab();
    vi.advanceTimersByTime(5000);
    await flushEffects();
    expect(container.textContent).toContain('OldUser');
    expect(container.textContent).not.toContain('NewUser');
    await clickAlliancesTab();
    expect(container.textContent).toContain('同盟ランキングを取得できませんでした');
    renderModal({ mapGeneration: 1 });
    await flushEffects();
    expect(container.textContent).toContain('同盟ランキングを取得できませんでした');
    await clickPlayersTab();
    expect(container.textContent).toContain('NewUser');
  });

  it('5秒ポーリング・通信中の重複抑止・非表示スキップ・復帰時再取得が正しく動作する', async () => {
    const d1 = createDeferred<PlayerRankingEntry[]>();
    const d2 = createDeferred<PlayerRankingEntry[]>();
    const d3 = createDeferred<PlayerRankingEntry[]>();
    const spy = vi
      .spyOn(api, 'getPlayerRankings')
      .mockReturnValueOnce(d1.promise)
      .mockReturnValueOnce(d2.promise)
      .mockReturnValueOnce(d3.promise);

    renderModal({ phase: 'active', seasonId: 1 });
    await flushEffects();
    expect(spy).not.toHaveBeenCalled();

    await clickPlayersTab();
    expect(spy).toHaveBeenCalledTimes(1);

    d1.resolve([makePlayer(1, 'Alice', 10)]);
    await flushEffects();
    expect(container.textContent).toContain('Alice');

    // 5秒後にサイレント再取得が発行される
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    // 2回目が通信中のままさらに5秒経過しても二重送信されない
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    d2.resolve([makePlayer(1, 'Alice', 15)]);
    await flushEffects();

    // タブ非表示中はポーリングをスキップし、可視復帰で即座に再取得する
    fakeDoc.hidden = true;
    vi.advanceTimersByTime(10_000);
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    fakeDoc.hidden = false;
    fakeDoc.dispatchVisibilityChange();
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(3);

    d3.resolve([makePlayer(1, 'Alice', 20)]);
    await flushEffects();
    expect(container.textContent).toContain('20');
  });

  it('通信中に active から frozen へ遷移しても最終取得をスキップせず、古い応答を破棄してポーリングを停止する', async () => {
    const d1 = createDeferred<PlayerRankingEntry[]>();
    const d2 = createDeferred<PlayerRankingEntry[]>();
    const d3 = createDeferred<PlayerRankingEntry[]>();
    const spy = vi
      .spyOn(api, 'getPlayerRankings')
      .mockReturnValueOnce(d1.promise)
      .mockReturnValueOnce(d2.promise)
      .mockReturnValueOnce(d3.promise);

    renderModal({ phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickPlayersTab();

    d1.resolve([makePlayer(1, 'InitialUser', 10)]);
    await flushEffects();

    // 5秒ポーリングで2回目リクエストが通信中になる
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    // 2回目が未完了のまま frozen へ遷移しても3回目の最終取得がスキップされず実行される
    renderModal({ phase: 'frozen', seasonId: 1 });
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(3);

    // 古い2回目応答が後から返っても無視され、3回目応答のみ反映される
    d2.resolve([makePlayer(2, 'StaleMidFlightUser', 50)]);
    await flushEffects();
    expect(container.textContent).not.toContain('StaleMidFlightUser');

    d3.resolve([makePlayer(3, 'FinalFrozenUser', 99)]);
    await flushEffects();
    expect(container.textContent).toContain('FinalFrozenUser');
    expect(container.textContent).toContain('99');

    // frozen 移行後はタイマー経過やタブ復帰でも再取得しない
    vi.advanceTimersByTime(15_000);
    fakeDoc.dispatchVisibilityChange();
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(3);
  });

  it('初回ロード中に phase が frozen へ切り替わっても読み込み中状態が固まらない', async () => {
    const d1 = createDeferred<PlayerRankingEntry[]>();
    const d2 = createDeferred<PlayerRankingEntry[]>();
    const d3 = createDeferred<PlayerRankingEntry[]>();
    const spy = vi
      .spyOn(api, 'getPlayerRankings')
      .mockReturnValueOnce(d1.promise)
      .mockReturnValueOnce(d2.promise)
      .mockReturnValueOnce(d3.promise);

    renderModal({ phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickPlayersTab();
    expect(container.textContent).toContain('読み込み中...');

    // 初回完了前に frozen へ切り替わってエラーになった場合も再試行ボタンが有効化される
    renderModal({ phase: 'frozen', seasonId: 1 });
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    d1.resolve([makePlayer(1, 'IgnoredFirst', 1)]);
    d2.reject(new Error('一時エラー'));
    await flushEffects();

    expect(container.textContent).not.toContain('読み込み中...');
    expect(container.textContent).toContain('一時エラー');
    const retryBtn = container.findButtons().find((b) => b.textContent === '再試行');
    expect(retryBtn).toBeDefined();
    expect(retryBtn!.disabled).toBe(false);

    retryBtn!.click();
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(3);

    d3.resolve([makePlayer(4, 'RecoveredUser', 42)]);
    await flushEffects();
    expect(container.textContent).toContain('RecoveredUser');
    expect(container.textContent).not.toContain('一時エラー');
  });

  it('seasonId 変更時は状態をリセットし、前シーズンの遅延応答を破棄する', async () => {
    const d1 = createDeferred<PlayerRankingEntry[]>();
    const d2 = createDeferred<PlayerRankingEntry[]>();
    const spy = vi
      .spyOn(api, 'getPlayerRankings')
      .mockReturnValueOnce(d1.promise)
      .mockReturnValueOnce(d2.promise);

    renderModal({ phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickPlayersTab();
    expect(spy).toHaveBeenCalledTimes(1);

    // シーズン1の応答前にシーズン2へ切り替え
    renderModal({ phase: 'active', seasonId: 2 });
    await flushEffects();
    expect(spy).toHaveBeenCalledTimes(2);

    d1.resolve([makePlayer(1, 'OldSeasonPlayer', 100)]);
    await flushEffects();
    expect(container.textContent).not.toContain('OldSeasonPlayer');

    d2.resolve([makePlayer(2, 'NewSeasonPlayer', 25)]);
    await flushEffects();
    expect(container.textContent).toContain('NewSeasonPlayer');
  });

  it('大量勢力の一覧は100件ずつ段階描画し、検索は200msデバウンスして件数上限をリセットする', async () => {
    vi.spyOn(api, 'getPlayerRankings').mockResolvedValue([]);
    const manyFactions: FactionSummary[] = Array.from({ length: 130 }, (_, idx) => ({
      id: idx + 1,
      name: `Faction_${String(idx + 1).padStart(3, '0')}`,
      color_id: idx % 256,
      leader_user_id: idx + 1,
      leader_name: `Leader_${idx + 1}`,
      initial_core_used: 1,
      territory_count: 200 - idx,
      core_count: 1,
      member_count: 1,
    }));

    renderModal({ factions: manyFactions, phase: 'active', seasonId: 1 });
    await flushEffects();

    expect(container.textContent).toContain('Faction_001');
    expect(container.textContent).toContain('Faction_100');
    expect(container.textContent).not.toContain('Faction_101');

    const moreBtn = container
      .findButtons()
      .find((b) => b.textContent.includes('さらに表示（残り 30 件）'));
    expect(moreBtn).toBeDefined();
    moreBtn!.click();
    await flushEffects();
    expect(container.textContent).toContain('Faction_130');

    // デバウンス時間 (200ms) 未満では絞り込まれず、200ms 経過後に一致項目のみ表示される
    const searchInput = (function findInput(n: FakeNode): FakeHTMLElement | null {
      if (n instanceof FakeHTMLElement && n.tagName === 'INPUT' && n.type === 'search') {
        return n;
      }
      for (const ch of n.childNodes) {
        const hit = findInput(ch);
        if (hit) return hit;
      }
      return null;
    })(container);
    expect(searchInput).not.toBeNull();
    searchInput!.triggerInput('Faction_125');
    await flushEffects();
    expect(container.textContent).toContain('Faction_001');

    vi.advanceTimersByTime(200);
    await flushEffects();
    expect(container.textContent).not.toContain('Faction_001');
    expect(container.textContent).toContain('Faction_125');
  });

  it('同盟タブは同時点の公開情報を合算表示し、加盟勢力名でも検索でき全体順位を保持する', async () => {
    const playerSpy = vi.spyOn(api, 'getPlayerRankings').mockResolvedValue([]);
    const factions: FactionSummary[] = [
      {
        id: 1,
        name: '青葉藩',
        color_id: 2,
        leader_user_id: 1,
        leader_name: 'Alice',
        initial_core_used: 1,
        territory_count: 30,
        core_count: 1,
        member_count: 2,
      },
      {
        id: 2,
        name: '赤城藩',
        color_id: 4,
        leader_user_id: 2,
        leader_name: 'Bob',
        initial_core_used: 1,
        territory_count: 50,
        core_count: 1,
        member_count: 3,
      },
      {
        id: 3,
        name: '白雪藩',
        color_id: 6,
        leader_user_id: 3,
        leader_name: 'Carol',
        initial_core_used: 1,
        territory_count: 80,
        core_count: 1,
        member_count: 6,
      },
    ];
    const alliances: Alliance[] = [
      { id: 10, name: '小規模同盟', color_id: 1, members: [1] },
      { id: 20, name: '大連合', color_id: 3, members: [2, 3] },
    ];
    const rankingSpy = vi.spyOn(api, 'getAllianceRankings').mockResolvedValue(
      rankings(factions.map(f => ({ ...f, ranking_alliance_id: f.id === 1 ? 10 : 20 })), alliances)
    );

    renderModal({ factions, phase: 'active', seasonId: 1 });
    await flushEffects();
    expect(rankingSpy).not.toHaveBeenCalled();
    await clickAlliancesTab();
    expect(playerSpy).not.toHaveBeenCalled();
    expect(rankingSpy).toHaveBeenCalledTimes(1);

    const text = container.textContent;
    expect(text).toContain('大連合');
    expect(text).toContain('130');
    expect(text).toContain('小規模同盟');
    expect(text).toContain('30');
    expect(text.indexOf('大連合')).toBeLessThan(text.indexOf('小規模同盟'));

    // 加盟勢力名で検索しても一致し、全体順位 (#2) が保持される
    const searchInput = (function findInput(n: FakeNode): FakeHTMLElement | null {
      if (n instanceof FakeHTMLElement && n.tagName === 'INPUT' && n.type === 'search') {
        return n;
      }
      for (const ch of n.childNodes) {
        const hit = findInput(ch);
        if (hit) return hit;
      }
      return null;
    })(container);
    expect(searchInput).not.toBeNull();
    searchInput!.triggerInput('青葉藩');
    await flushEffects();
    vi.advanceTimersByTime(200);
    await flushEffects();

    expect(container.textContent).not.toContain('大連合');
    expect(container.textContent).toContain('小規模同盟');
    expect(container.textContent).toContain('#2');
  });

  it('非表示中は勢力購読を止め、復帰時に再開する', async () => {
    const subscription = vi.fn();
    vi.spyOn(api, 'getPlayerRankings').mockResolvedValue([]);
    const poll = vi.spyOn(api, 'getAllianceRankings').mockResolvedValue(rankings([], []));
    const full = vi.spyOn(api, 'listFactions').mockResolvedValue([]);
    renderModal({ onFactionSubscription: subscription });
    await flushEffects();
    await clickPlayersTab();
    await clickAlliancesTab();
    for (let i = 0; i < 12; i++) {
      vi.advanceTimersByTime(5000);
      await flushEffects();
    }
    expect(poll).toHaveBeenCalledTimes(13);
    expect(full).not.toHaveBeenCalled();
    await clickTab('勢力');
    expect(subscription.mock.calls).toEqual([[true], [false], [true]]);
  });

  it('同盟が存在しない場合は取得成功後に空状態メッセージを表示する', async () => {
    vi.spyOn(api, 'getPlayerRankings').mockResolvedValue([]);
    vi.spyOn(api, 'getAllianceRankings').mockResolvedValue(rankings(SAMPLE_FACTIONS, []));
    renderModal({ factions: SAMPLE_FACTIONS, phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickAlliancesTab();

    expect(container.textContent).toContain('現在、結成されている同盟はありません。');
  });

  it('領土10の取得後に100へ増えて加盟しても旧領土で集計しない', async () => {
    const gate = createDeferred<Rankings>();
    const member = { ...SAMPLE_FACTIONS[0], id: 2, ranking_alliance_id: null, territory_count: 10 };
    const joined = [{ id: 10, name: '新同盟', color_id: 1, members: [2] }];
    vi.spyOn(api, 'getAllianceRankings').mockReturnValueOnce(gate.promise)
      .mockResolvedValue(rankings([{ ...member, ranking_alliance_id: 10, territory_count: 100 }], joined));
    renderModal({ phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickAlliancesTab();
    gate.resolve(rankings([member], joined));
    await flushEffects();
    expect(container.textContent).not.toContain('新同盟');
    expect(container.textContent).toContain('加盟勢力情報が揃っていない');
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(container.textContent).toContain('新同盟');
    expect(container.textContent).toContain('100');
  });

  it('同盟タブは初回取得失敗から再試行で復旧し、前回表示中の欠落・取得失敗では部分合計を出さず更新失敗を明示する', async () => {
    const f1: FactionSummary = { ...SAMPLE_FACTIONS[0], ranking_alliance_id: 10, id: 1, name: '青葉藩', territory_count: 30, member_count: 2 };
    const f2: FactionSummary = { ...SAMPLE_FACTIONS[0], ranking_alliance_id: 10, id: 2, name: '赤城藩', territory_count: 50, member_count: 3 };
    const alliance = { id: 10, name: '青赤同盟', color_id: 1, members: [1, 2] };
    const rankingSpy = vi.spyOn(api, 'getAllianceRankings')
      .mockRejectedValueOnce(new Error('外交取得エラー'))
      .mockResolvedValueOnce(rankings([f1, f2], [alliance]))
      .mockResolvedValueOnce(rankings([f1], [alliance]))
      .mockRejectedValueOnce(new Error('勢力取得エラー'))
      .mockResolvedValueOnce(rankings([f1, { ...f2, ranking_alliance_id: null }], [{ ...alliance, members: [1] }]));

    renderModal({ factions: [f1], phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickAlliancesTab();

    // 初回取得失敗時はゼロ件メッセージではなく失敗状態と再試行ボタンを表示する
    expect(container.textContent).toContain('外交取得エラー');
    expect(container.textContent).toContain('同盟ランキングを取得できませんでした。');
    expect(container.textContent).not.toContain('現在、結成されている同盟はありません。');

    const retry1 = container.findButtons().find((b) => b.textContent === '再試行');
    expect(retry1).toBeDefined();
    retry1!.click();
    await flushEffects();

    // 再試行で復旧し、合計 80 / 5 が表示される
    expect(container.textContent).toContain('青赤同盟');
    expect(container.textContent).toContain('80');
    expect(container.textContent).not.toContain('外交取得エラー');

    // ポーリングで加盟先 ID が勢力一覧に欠落した場合、部分合計 (30) を確定順位にせず前回表示 (80) を維持する
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(container.textContent).toContain('加盟勢力情報が揃っていないため更新できませんでした');
    expect(container.textContent).toContain('80');

    // 取得失敗でも前回表示 (80) を維持し、更新できなかったことを明示する
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(container.textContent).toContain('更新できませんでした: 勢力取得エラー');
    expect(container.textContent).toContain('80');

    // 加盟変更が正常応答で揃うと最新値 (30) へ更新される
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(rankingSpy).toHaveBeenCalledTimes(5);
    expect(container.textContent).not.toContain('更新できませんでした');
    expect(container.textContent).toContain('30');
    expect(container.textContent).not.toContain('80');
  });

  it('同盟タブはシーズン切替で旧結果を破棄し、旧シーズンの遅延応答と別season_idの応答を拒否する', async () => {
    const oldResult = createDeferred<Rankings>();
    const newResult = createDeferred<Rankings>();
    vi.spyOn(api, 'getAllianceRankings')
      .mockReturnValueOnce(oldResult.promise)
      .mockReturnValueOnce(newResult.promise)
      .mockResolvedValueOnce(rankings(SAMPLE_FACTIONS, [], 999));

    renderModal({ factions: SAMPLE_FACTIONS, phase: 'active', seasonId: 1, apiSeasonId: 10 });
    await flushEffects();
    await clickAlliancesTab();
    expect(container.textContent).toContain('読み込み中...');

    // 旧シーズンの応答前にシーズン2へ切り替え
    renderModal({ factions: SAMPLE_FACTIONS, phase: 'active', seasonId: 2, apiSeasonId: 20 });
    await flushEffects();

    oldResult.resolve(rankings([{ ...SAMPLE_FACTIONS[0], ranking_alliance_id: 1 }],
      [{ id: 1, name: '旧シーズン同盟', color_id: 1, members: [1] }], 10));
    await flushEffects();
    expect(container.textContent).not.toContain('旧シーズン同盟');

    newResult.resolve(rankings([{ ...SAMPLE_FACTIONS[0], ranking_alliance_id: 2 }],
      [{ id: 2, name: '新シーズン同盟', color_id: 3, members: [1] }], 20));
    await flushEffects();
    expect(container.textContent).toContain('新シーズン同盟');

    // 別 season_id の応答が返ってきたら更新失敗を明示し、新シーズン同盟の表示を保つ
    vi.advanceTimersByTime(5_000);
    await flushEffects();
    expect(container.textContent).toContain('別シーズンのデータが返されたため更新できませんでした');
    expect(container.textContent).toContain('新シーズン同盟');
    expect(container.textContent).not.toContain('別シーズン同盟');
  });

  it('同盟タブの加盟勢力名は展開ボタンのタップ相当・Enter・Spaceで開閉できる', async () => {
    const f1: FactionSummary = { ...SAMPLE_FACTIONS[0], ranking_alliance_id: 10, id: 1, name: '青葉藩', territory_count: 30, member_count: 2 };
    const f2: FactionSummary = { ...SAMPLE_FACTIONS[0], ranking_alliance_id: 10, id: 2, name: '赤城藩', territory_count: 50, member_count: 3 };
    vi.spyOn(api, 'getAllianceRankings').mockResolvedValue(
      rankings([f1, f2], [{ id: 10, name: '青赤同盟', color_id: 1, members: [1, 2] }])
    );

    renderModal({ factions: [f1, f2], phase: 'active', seasonId: 1 });
    await flushEffects();
    await clickAlliancesTab();

    // 初期状態では折りたたまれている
    expect(container.textContent).not.toContain('青葉藩');
    expect(container.textContent).not.toContain('赤城藩');
    const getToggle = () =>
      container.findButtons().find((b) => b.className.includes('ranking-alliance-toggle'));

    // タップ相当（click）で展開
    let toggle = getToggle();
    expect(toggle).toBeDefined();
    expect(toggle!.getAttribute('aria-expanded')).toBe('false');
    toggle!.click();
    await flushEffects();
    expect(container.textContent).toContain('青葉藩');
    expect(container.textContent).toContain('赤城藩');
    expect(getToggle()!.getAttribute('aria-expanded')).toBe('true');

    // Enter で閉じる
    const enterEv = getToggle()!.triggerKeyDown({ key: 'Enter' });
    await flushEffects();
    expect(enterEv.defaultPrevented).toBe(true);
    expect(container.textContent).not.toContain('青葉藩');
    expect(getToggle()!.getAttribute('aria-expanded')).toBe('false');

    // Space で再び展開
    const spaceEv = getToggle()!.triggerKeyDown({ key: ' ' });
    await flushEffects();
    expect(spaceEv.defaultPrevented).toBe(true);
    expect(container.textContent).toContain('青葉藩');
    expect(container.textContent).toContain('赤城藩');
    expect(getToggle()!.getAttribute('aria-expanded')).toBe('true');
  });

  it('勢力ランキングのポイント純増減に /10T 表記を出さず、ツールチップで決算間隔を確認できる', () => {
    renderModal({
      factions: [
        {
          ...SAMPLE_FACTIONS[0],
          points: 250,
          settlement_net: 12,
        },
      ],
    });

    expect(container.textContent).toContain('+12');
    expect(container.textContent).not.toContain('/10T');
    const tooltipDiv = container
      .findAll((el) => el.tagName === 'DIV' && el.getAttribute('title')?.includes('決算純増減') === true)[0];
    expect(tooltipDiv?.getAttribute('title')).toContain('（10Tごと）');
  });

  it('勢力ランキングのポイント列ヘッダーに実際の pointUnit 表記を表示する', () => {
    renderModal({ pointUnit: '💰' });

    const headers = container.findAll((el) => el.tagName === 'TH');
    expect(headers.map((th) => th.textContent)).toContain('💰');
    expect(headers.map((th) => th.textContent)).not.toContain('ポイント');
  });
});

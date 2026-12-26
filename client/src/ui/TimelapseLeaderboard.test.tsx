import { render } from 'preact';
import { expect, it, vi } from 'vitest';
import { FakeDocument } from './testFakeDom';
import { TimelapseLeaderboard } from './TimelapseLeaderboard';

it('同盟なしの保護国防衛を情勢と出来事で一戦役として表示する', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const draw = () => render(<TimelapseLeaderboard displayedFrameId={1}
    state={{ frameId: 1, tickNumber: 1, prev: null, current: { totalLandCells: 10, occupiedCells: 0, entries: [] } }}
    factionMap={new Map()} hasDiplomacyData lastEventId={1}
    diplomacySnapshot={{ campaigns: [{ id: 7, origin: 1, target: 2, members: [] }],
      wars: [2, 3].map(b => ({ a: 1, b, a_captures: 0, b_captures: 0, war_id: 7 })) }}
    cumulativeEvents={[{ id: 1, tick_number: 1, kind: 'war_declared', faction_a: 1, faction_b: 2,
      payload: { attacker: 1, defender: 2, auto_defenders: [3] }, created_at: 't' }]} />, root);
  try {
    draw();
    const tab = (n: number) => doc.body.findAll(el => el.getAttribute('role') === 'tab')[n].click();
    tab(1); draw();
    expect(root.textContent).toContain('交戦中 (1)');
    expect(root.textContent).toContain('勢力 #1 vs 勢力 #2');
    tab(2); draw();
    expect(root.textContent).toContain('防衛参戦 +1');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('1,000件を40行ずつ表示し、新規イベントなしの100フレームで再整形しない', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  let reads = 0;
  let indexed = 0;
  const events = Array.from({ length: 10_000 }, (_, i) => ({
    id: i + 1, tick_number: i + 1, get kind() { reads++; return 'war_declared'; },
    faction_a: 1, faction_b: 2, payload: { attacker: 1, defender: 2 }, created_at: 't',
  }));
  const tracked = new Proxy(events, { get(list, key, receiver) {
    if (typeof key === 'string' && /^\d+$/.test(key)) indexed++;
    return Reflect.get(list, key, receiver);
  } });
  const factionMap = new Map();
  const eventFrameIdMap = new Map(events.map(e => [e.id, e.id]));
  const seek = vi.fn();
  function draw(id: number, last = 1000) {
    const state = { frameId: id, tickNumber: id, prev: null,
      current: { totalLandCells: 10, occupiedCells: 0, entries: [] } };
    render(<TimelapseLeaderboard displayedFrameId={id} state={state} factionMap={factionMap}
      hasDiplomacyData cumulativeEvents={tracked} lastEventId={last} eventFrameIdMap={eventFrameIdMap}
      onSeekToEvent={seek} />, root);
  }
  try {
    draw(2, 2);
    expect(reads).toBe(0);
    const tab = (n: number) => doc.body.findAll(el => el.getAttribute('role') === 'tab')[n].click();
    for (let i = 0; i < 3; i++) {
      tab(2); draw(2, 2);
      tab(0); draw(2, 2);
    }
    expect(indexed).toBeLessThan(100);
    doc.body.findAll(el => el.getAttribute('role') === 'tab')[2].click();
    draw(1000);
    const rows = () => doc.body.findAll(el => el.tagName === 'LI');
    expect(rows()).toHaveLength(40);
    indexed = 0;
    for (let i = 1; i <= 1000; i++) draw(i, i);
    expect(indexed).toBeLessThan(55_000);
    expect(rows()[0].textContent).toContain('T#1000');
    const first = reads;
    expect(first).toBeGreaterThan(0);
    for (let i = 1; i <= 100; i++) draw(1000 + i);
    expect(reads).toBe(first);
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '古い出来事')[0].click();
    draw(1100);
    expect(rows()[0].textContent).toContain('T#960');
    draw(3, 3);
    expect(rows()).toHaveLength(3);
    rows()[0].findAll(el => el.tagName === 'BUTTON')[0].click();
    expect(seek).toHaveBeenCalledWith(3);
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '外交・他')[0].click();
    draw(3, 3);
    expect(rows()).toHaveLength(0);
    const classified = indexed;
    tab(0); draw(3, 3);
    tab(2); draw(3, 3);
    expect(indexed - classified).toBeLessThan(100);
    doc.body.findAll(el => el.tagName === 'BUTTON' && el.textContent === '戦争')[0].click();
    draw(99, 99);
    expect(rows()).toHaveLength(40);
    expect(rows()[0].textContent).toContain('T#99');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('未表示や再集計待ちでは順位を出さず、表示中のフレームの集計だけを表示する', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const first = {
    frameId: 1, tickNumber: 0, prev: null,
    current: { totalLandCells: 8, occupiedCells: 0, entries: [] },
  };
  const second = {
    frameId: 2, tickNumber: 10, prev: first.current,
    current: { totalLandCells: 8, occupiedCells: 2, entries: [{ factionId: 7, territoryCount: 2 }] },
  };
  const factionMap = new Map([[7, { id: 7, name: '北部', color_id: 3 }]]);
  try {
    render(<TimelapseLeaderboard displayedFrameId={null} state={null} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toBe('');
    render(<TimelapseLeaderboard displayedFrameId={1} state={first} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toContain('T#0');
    expect(doc.body.textContent).toContain('領土を持つ勢力がありません');
    render(<TimelapseLeaderboard displayedFrameId={2} state={first} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toBe('');
    render(<TimelapseLeaderboard displayedFrameId={2} state={second} factionMap={factionMap} />, root);
    expect(doc.body.textContent).toContain('T#10');
    expect(doc.body.textContent).toContain('北部');
    expect(doc.body.textContent).toContain('1勢力 · 支配 25.0%');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('外交データがある場合は3タブ（ランキング・情勢・出来事）を切替でき、出来事クリックでシークできる', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const state = {
    frameId: 5,
    tickNumber: 12,
    prev: null,
    current: {
      totalLandCells: 20,
      occupiedCells: 10,
      entries: [
        { factionId: 1, territoryCount: 6 },
        { factionId: 2, territoryCount: 4 },
      ],
    },
  };
  const factionMap = new Map([
    [1, { id: 1, name: '赤国', color_id: 1 }],
    [2, { id: 2, name: '青国', color_id: 2 }],
  ]);
  const diplomacySnapshot = {
    wars: [{ a: 1, b: 2, attacker: 1, a_captures: 8, b_captures: 3 }],
    truces: [{ a: 1, b: 3, expires_tick: 17 }],
    alliances: [{ id: 10, name: '北方同盟', color_id: 4, members: [1] }],
  };
  const events = [
    { id: 1, tick_number: 10, kind: 'war_declared', faction_a: 1, faction_b: 2, payload: { attacker: 1, defender: 2 }, created_at: 't1' },
    { id: 2, tick_number: 12, kind: 'war_ended', faction_a: 1, faction_b: 2, payload: { a: 1, b: 2, a_captures: 8, b_captures: 3, reason: 'ceasefire' }, created_at: 't2' },
  ];
  const onSeekToEvent = vi.fn();

  try {
    render(
      <TimelapseLeaderboard
        displayedFrameId={5}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={true}
        diplomacySnapshot={diplomacySnapshot}
        frameEvents={[events[1]]}
        cumulativeEvents={events}
        onSeekToEvent={onSeekToEvent}
      />,
      root
    );

    // ランキングタブ：交戦バッジ ⚔ が表示される
    expect(doc.body.textContent).toContain('⚔');

    // 情勢タブへ切替
    const tabs = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.getAttribute('role') === 'tab');
    expect(tabs.length).toBe(3);
    tabs[1].click();
    render(
      <TimelapseLeaderboard
        displayedFrameId={5}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={true}
        diplomacySnapshot={diplomacySnapshot}
        frameEvents={[events[1]]}
        cumulativeEvents={events}
        onSeekToEvent={onSeekToEvent}
      />,
      root
    );
    expect(doc.body.textContent).toContain('8 - 3');
    expect(doc.body.textContent).toContain('北方同盟');
    expect(doc.body.textContent).toContain('残5T');

    // 出来事タブへ切替してクリックでシーク
    tabs[2].click();
    render(
      <TimelapseLeaderboard
        displayedFrameId={5}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={true}
        diplomacySnapshot={diplomacySnapshot}
        frameEvents={[events[1]]}
        cumulativeEvents={events}
        onSeekToEvent={onSeekToEvent}
      />,
      root
    );
    expect(doc.body.textContent).toContain('戦績 8-3');
    const eventBtns = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-event-btn'));
    expect(eventBtns.length).toBe(2);
    eventBtns[0].click();
    expect(onSeekToEvent).toHaveBeenCalledWith(2);
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('同盟データがある場合はランキングの勢力単位／同盟単位を切替でき、未加盟勢力も表示される', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const state = {
    frameId: 5,
    tickNumber: 20,
    prev: null,
    current: {
      totalLandCells: 20,
      occupiedCells: 15,
      entries: [
        { factionId: 1, territoryCount: 4 },
        { factionId: 2, territoryCount: 5 },
        { factionId: 3, territoryCount: 6 },
      ],
    },
  };
  const factionMap = new Map([
    [1, { id: 1, name: '赤国', color_id: 1 }],
    [2, { id: 2, name: '青国', color_id: 2 }],
    [3, { id: 3, name: '緑国', color_id: 3 }],
  ]);
  const alliances = [{ id: 10, name: '北方同盟', color_id: 4, members: [1, 2] }];
  const diplomacySnapshot = {
    wars: [{ a: 2, b: 3, attacker: 2, a_captures: 3, b_captures: 1 }],
    alliances,
  };

  try {
    // 同盟データがない場合は切替ボタンを表示しない
    render(
      <TimelapseLeaderboard
        displayedFrameId={5}
        state={state}
        factionMap={factionMap}
        hasAllianceData={false}
      />,
      root
    );
    expect(doc.body.findAll((el) => el.className.includes('tl-lb-scope-btn')).length).toBe(0);

    // 同盟データがある場合は切替できる
    const props = {
      displayedFrameId: 5,
      state,
      factionMap,
      hasDiplomacyData: true,
      hasAllianceData: true,
      alliances,
      diplomacySnapshot,
    };
    render(<TimelapseLeaderboard {...props} />, root);
    expect(doc.body.textContent).toContain('勢力ランキング');
    const scopeBtns = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-lb-scope-btn'));
    expect(scopeBtns.length).toBe(2);

    // 同盟単位へ切替
    scopeBtns[1].click();
    render(<TimelapseLeaderboard {...props} />, root);
    expect(doc.body.textContent).toContain('同盟ランキング');
    expect(doc.body.textContent).toContain('北方同盟');
    expect(doc.body.textContent).toContain('9'); // 4 + 5 の合算領土数
    expect(doc.body.textContent).toContain('緑国'); // 未加盟勢力も表示
    expect(doc.body.textContent).toContain('1同盟・1単独 · 支配 75.0%');
    expect(doc.body.textContent).toContain('⚔'); // メンバーの交戦バッジを反映
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('同盟データ未記録(null)は外交同盟へフォールバックせず、差分やNEWも出さない', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const state = {
    frameId: 5,
    tickNumber: 20,
    prev: {
      totalLandCells: 20,
      occupiedCells: 4,
      entries: [{ factionId: 1, territoryCount: 4 }],
    },
    current: {
      totalLandCells: 20,
      occupiedCells: 6,
      entries: [{ factionId: 1, territoryCount: 6 }],
    },
  };
  const factionMap = new Map([
    [1, { id: 1, name: 'A国', color_id: 1 }],
    [2, { id: 2, name: 'B国', color_id: 2 }],
  ]);
  const alliances = [{ id: 10, name: '連合', color_id: 4, members: [1, 2] }];
  const diplomacySnapshot = { alliances };

  try {
    const props = {
      displayedFrameId: 5,
      state,
      factionMap,
      hasDiplomacyData: true,
      hasAllianceData: true,
      alliances: null,
      prevAlliances: alliances,
      diplomacySnapshot,
    };
    render(<TimelapseLeaderboard {...props} />, root);
    const scopeBtns = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-lb-scope-btn'));
    scopeBtns[1].click();
    render(<TimelapseLeaderboard {...props} />, root);
    expect(doc.body.textContent).toContain('A国');
    expect(doc.body.textContent).not.toContain('連合');
    expect(doc.body.textContent).not.toContain('NEW');
    expect(doc.body.textContent).not.toContain('+2');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('領土ゼロで交戦中の加盟勢力も含めて加盟数・加盟名・交戦バッジを表示する', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const state = {
    frameId: 5,
    tickNumber: 20,
    prev: null,
    current: {
      totalLandCells: 20,
      occupiedCells: 6,
      entries: [{ factionId: 1, territoryCount: 6 }],
    },
  };
  const factionMap = new Map([
    [1, { id: 1, name: 'A国', color_id: 1 }],
    [2, { id: 2, name: 'B国', color_id: 2 }],
    [3, { id: 3, name: 'C国', color_id: 3 }],
  ]);
  const alliances = [{ id: 10, name: '連合', color_id: 4, members: [1, 2] }];
  // 領土0の B国(2) が交戦中
  const diplomacySnapshot = {
    wars: [{ a: 2, b: 3, attacker: 2, a_captures: 0, b_captures: 2 }],
    alliances,
  };

  try {
    const props = {
      displayedFrameId: 5,
      state,
      factionMap,
      hasDiplomacyData: true,
      hasAllianceData: true,
      alliances,
      diplomacySnapshot,
    };
    render(<TimelapseLeaderboard {...props} />, root);
    const scopeBtns = doc.body.findAll((el) => el.tagName === 'BUTTON' && el.className.includes('tl-lb-scope-btn'));
    scopeBtns[1].click();
    render(<TimelapseLeaderboard {...props} />, root);

    // 領土合計はAのみ(6)、加盟数は2、交戦バッジあり、titleにA・B両方の名前
    expect(doc.body.textContent).toContain('連合');
    expect(doc.body.textContent).toContain('6');
    expect(doc.body.textContent).toContain('⚔');
    const memberCount = doc.body.findAll((el) => el.className.includes('tl-lb-member-count'));
    expect(memberCount[0]?.textContent).toBe('2');
    const nameEl = doc.body.findAll((el) => el.className.includes('tl-lb-name'));
    expect(nameEl[0]?.getAttribute('title')).toContain('A国・B国');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('外交スナップショットのない旧録画でも同盟履歴があれば同盟ドットと名前を表示し、空配列・未記録では捏造しない', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  const root = doc.body as unknown as Element;
  const state = {
    frameId: 3,
    tickNumber: 12,
    prev: null,
    current: {
      totalLandCells: 20,
      occupiedCells: 10,
      entries: [{ factionId: 1, territoryCount: 10 }],
    },
  };
  const factionMap = new Map([[1, { id: 1, name: 'A国', color_id: 1 }]]);
  const alliances = [{ id: 10, name: '旧連合', color_id: 4, members: [1] }];

  try {
    // 同盟履歴あり・外交スナップショットなし -> 同盟ドット・名前あり、交戦バッジなし
    render(
      <TimelapseLeaderboard
        displayedFrameId={3}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={false}
        hasAllianceData={true}
        alliances={alliances}
      />,
      root
    );
    expect(doc.body.findAll((el) => el.className.includes('tl-lb-ally-dot')).length).toBe(1);
    expect(doc.body.findAll((el) => el.className.includes('tl-lb-name'))[0]?.getAttribute('title')).toContain('旧連合');
    expect(doc.body.textContent).not.toContain('⚔');

    // 解散後の明示空配列 -> 同盟ドット・交戦バッジなし
    render(
      <TimelapseLeaderboard
        displayedFrameId={3}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={false}
        hasAllianceData={true}
        alliances={[]}
      />,
      root
    );
    expect(doc.body.findAll((el) => el.className.includes('tl-lb-ally-dot')).length).toBe(0);
    expect(doc.body.textContent).not.toContain('⚔');

    // 完全未記録（null） -> 同盟ドット・交戦バッジなし
    render(
      <TimelapseLeaderboard
        displayedFrameId={3}
        state={state}
        factionMap={factionMap}
        hasDiplomacyData={false}
        hasAllianceData={false}
        alliances={null}
      />,
      root
    );
    expect(doc.body.findAll((el) => el.className.includes('tl-lb-ally-dot')).length).toBe(0);
    expect(doc.body.textContent).not.toContain('⚔');
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

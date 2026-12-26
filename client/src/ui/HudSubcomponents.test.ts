import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import { api } from '../shared/api';
import { FakeDocument } from './testFakeDom';
import { buildEncirclementDisplay, clearCellMetaCache, computeCellMetaFetchDelayMs, HoverInspectorPanel } from './HudSubcomponents';

let mockIsMobile = false;
let mockIsTouchUi = false;
vi.mock('./useCompactViewport', () => ({
  useCompactViewport: () => ({ isMobile: mockIsMobile, isTouchUi: mockIsTouchUi }),
}));

it('操作不可とAP不足から対応する解説を開き、対象外のエラーにはリンクを付けない', () => {
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const root = doc.body as unknown as HTMLElement;
  const onOpenHelp = vi.fn();
  function show(info: object) {
    const props = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => ({ x: 1, y: 2, terrain: 1, factionId: 0, ...info }),
      selectedCell: { x: 1, y: 2 },
      factionMap: new Map(), season: { phase: 'active' }, user: null,
      actionMode: 0, availableAp: 2, onOpenHelp,
    } as unknown as Parameters<typeof HoverInspectorPanel>[0];
    act(() => render(h(HoverInspectorPanel, props), root));
    return doc.body.findAll(el => el.className === 'action-help');
  }
  try {
    show({ blockedReason: '最大3層', blockedHelp: 'layers' })[0].click();
    expect(onOpenHelp).toHaveBeenLastCalledWith('layers');
    show({ terrain: 0, blockedReason: '海マス', blockedHelp: 'supply' })[0].click();
    expect(onOpenHelp).toHaveBeenLastCalledWith('supply');
    show({ canExecute: true, costAp: 3 })[0].click();
    expect(onOpenHelp).toHaveBeenLastCalledWith('ap');
    expect(show({ canExecute: true, costAp: 2 })).toHaveLength(0);
    expect(show({ blockedReason: '通信エラー' })).toHaveLength(0);
  } finally {
    render(null, root);
    vi.unstubAllGlobals();
  }
});

it('同じマスの選択中は表示を維持して期限ごとに一度だけ再取得する', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const root = doc.createElement('div') as unknown as HTMLElement;
  const cell = { x: 1, y: 2, terrain: 1, factionId: 3, isCore: false };
  const props = {
    subscribeInspect: () => () => {},
    getActiveInfo: () => cell,
    selectedCell: cell,
    factionMap: new Map(),
    season: { season_id: 1 },
    user: null,
  } as unknown as Parameters<typeof HoverInspectorPanel>[0];
  const meta = { x: 1, y: 2, faction_id: 3, painter_user_id: 4, painter_username: 'alice' };
  const fetchMeta = vi.spyOn(api, 'getCellMeta').mockResolvedValueOnce(meta)
    .mockResolvedValueOnce({ ...meta, painter_username: 'bob', encirclement_pending: true })
    .mockResolvedValue({ ...meta, painter_username: 'bob' });
  try {
    act(() => render(h(HoverInspectorPanel, props), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(root.textContent).toContain('alice');
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(root.textContent).toContain('bob');
    expect(fetchMeta).toHaveBeenCalledTimes(2);
    expect(root.textContent).toContain('未判定');
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(root.textContent).not.toContain('未判定');
    expect(fetchMeta).toHaveBeenCalledTimes(3);
    act(() => render(null, root));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(fetchMeta).toHaveBeenCalledTimes(3);
  } finally {
    render(null, root);
    clearCellMetaCache();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('不一致のマス詳細応答はキャッシュに入れず、選択中のマスは一時失敗後に上限付きで再試行し復旧できる', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const root = doc.createElement('div') as unknown as HTMLElement;
  const cell = { x: 4, y: 5, terrain: 1, factionId: 3, isCore: false };
  const props = {
    subscribeInspect: () => () => {},
    getActiveInfo: () => cell,
    selectedCell: cell,
    factionMap: new Map(),
    season: { season_id: 2 },
    user: null,
  } as unknown as Parameters<typeof HoverInspectorPanel>[0];

  // 1回目: 勢力不一致応答（キャッシュしない）→ 2回目: 通信失敗 → 3回目: 一致応答で復旧
  const fetchMeta = vi
    .spyOn(api, 'getCellMeta')
    .mockResolvedValueOnce({
      season_id: 2,
      x: 4,
      y: 5,
      faction_id: 99,
      is_core: false,
      painter_user_id: 1,
      painter_username: 'stale-painter',
    })
    .mockRejectedValueOnce(new Error('一時エラー'))
    .mockResolvedValue({
      season_id: 2,
      x: 4,
      y: 5,
      faction_id: 3,
      is_core: false,
      painter_user_id: 2,
      painter_username: 'fresh-painter',
    });

  try {
    act(() => render(h(HoverInspectorPanel, props), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(root.textContent).not.toContain('stale-painter');
    expect(root.textContent).toContain('取得失敗');

    // リトライ1回目（1500ms）: 通信失敗
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    expect(fetchMeta).toHaveBeenCalledTimes(2);
    expect(root.textContent).toContain('取得失敗');

    // リトライ2回目（3000ms）: 正常一致応答で復旧
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(fetchMeta).toHaveBeenCalledTimes(3);
    expect(root.textContent).toContain('fresh-painter');
  } finally {
    render(null, root);
    clearCellMetaCache();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('選択中マスの連続失敗は上限回数（初回+3回）で再試行を打ち切る', async () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', globalThis);
  const root = doc.createElement('div') as unknown as HTMLElement;
  const cell = { x: 8, y: 9, terrain: 1, factionId: 5, isCore: false };
  const props = {
    subscribeInspect: () => () => {},
    getActiveInfo: () => cell,
    selectedCell: cell,
    factionMap: new Map(),
    season: { season_id: 1 },
    user: null,
  } as unknown as Parameters<typeof HoverInspectorPanel>[0];

  const fetchMeta = vi.spyOn(api, 'getCellMeta').mockRejectedValue(new Error('常に失敗'));
  try {
    act(() => render(h(HoverInspectorPanel, props), root));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    await act(async () => { await vi.advanceTimersByTimeAsync(4500); });
    await act(async () => { await vi.advanceTimersByTimeAsync(20_000); });
    expect(fetchMeta).toHaveBeenCalledTimes(4);
    expect(root.textContent).toContain('取得失敗');
  } finally {
    render(null, root);
    clearCellMetaCache();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

describe('buildEncirclementDisplay', () => {
  it('包囲されていない場合は null を返す', () => {
    expect(buildEncirclementDisplay(null, undefined, 'Tick', 'T')).toBeNull();
    expect(buildEncirclementDisplay(undefined, undefined, 'Tick', 'T')).toBeNull();
    expect(
      buildEncirclementDisplay(
        {
          is_encircled: false,
          ticks: 0,
          required_ticks: 5,
          capturing_faction_id: null,
          cluster_size: 2,
          has_sea_supply: false,
        },
        undefined,
        'Tick',
        'T'
      )
    ).toBeNull();
  });

  it('包囲初期状態 (ticks=0, required_ticks=5) は残り5で次Tick陥落にならない', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: true,
        ticks: 0,
        required_ticks: 5,
        capturing_faction_id: 2,
        cluster_size: 4,
        has_sea_supply: false,
      },
      '赤帝国',
      'Tick',
      'T'
    );
    expect(res).toMatchObject({
      kind: 'encircled',
      capturerLabel: '赤帝国',
      progressText: '0 / 5',
      badgeText: '包囲中 (残 5T)',
    });
  });

  it('残り1 Tick (ticks=4, required_ticks=5) は次Tick陥落を表示する', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: true,
        ticks: 4,
        required_ticks: 5,
        capturing_faction_id: 2,
        cluster_size: 1,
        has_sea_supply: false,
      },
      '赤帝国',
      'Tick',
      'T'
    );
    expect(res).toMatchObject({
      kind: 'encircled',
      progressText: '4 / 5',
      badgeText: '包囲中 (次Tick陥落)',
      badgeTitle: expect.stringMatching(/赤帝国.*1マス.*連続 5Tick.*4\/5Tick/),
    });
  });

  it('ルール短縮により ticks > required_ticks の場合も remaining=0 かつ次Tick陥落になる', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: true,
        ticks: 7,
        required_ticks: 3,
        capturing_faction_id: 4,
        cluster_size: 3,
        has_sea_supply: false,
      },
      '青連盟',
      'Tick',
      'T'
    );
    expect(res).toMatchObject({
      kind: 'encircled',
      progressText: '7 / 3',
      badgeText: '包囲中 (次Tick陥落)',
    });
  });

  it('包囲陥落無効時 (required_ticks=0) は次Tick陥落にならず陥落なしを表示する', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: true,
        ticks: 0,
        required_ticks: 0,
        capturing_faction_id: 2,
        cluster_size: 3,
        has_sea_supply: false,
      },
      '赤帝国',
      'Tick',
      'T'
    );
    expect(res).toMatchObject({
      kind: 'encircled',
      capturerLabel: '赤帝国',
      progressText: '(陥落なし)',
      badgeText: '包囲中 (陥落なし)',
      badgeTitle: expect.stringContaining('陥落しません'),
    });
  });

  it('捕獲勢力名が未取得の場合は 勢力 #N にフォールバックする', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: true,
        ticks: 2,
        required_ticks: 5,
        capturing_faction_id: 12,
        cluster_size: 2,
        has_sea_supply: false,
      },
      undefined,
      'Tick',
      'T'
    );
    expect(res).toMatchObject({
      kind: 'encircled',
      capturerLabel: '勢力 #12',
    });
  });

  it('海上補給線ありでも非包囲の場合は null を返す', () => {
    const res = buildEncirclementDisplay(
      {
        is_encircled: false,
        ticks: 0,
        required_ticks: 5,
        capturing_faction_id: null,
        cluster_size: 6,
        has_sea_supply: true,
      },
      undefined,
      'Tick',
      'T'
    );
    expect(res).toBeNull();
  });
});

describe('computeCellMetaFetchDelayMs', () => {
  it('通常選択は 0ms、通常ホバーは 180ms を返す', () => {
    expect(computeCellMetaFetchDelayMs(true, false, 0.5)).toBe(0);
    expect(computeCellMetaFetchDelayMs(false, false, 0.5)).toBe(180);
  });

  it('キャッシュ破棄による再取得は選択・ホバーを問わず 200〜1699ms のジッターを返す', () => {
    expect(computeCellMetaFetchDelayMs(true, true, 0)).toBe(200);
    expect(computeCellMetaFetchDelayMs(false, true, 0.5)).toBe(950);
    expect(computeCellMetaFetchDelayMs(true, true, 1)).toBe(1699);
  });
});

describe('HoverInspectorPanel マス詳細再試行制御', () => {
  it('ホバー失敗後の明示選択と、上限到達後に別マスを経た再選択を新しい試行として取得し、同一選択中の上限は維持する', async () => {
    vi.useFakeTimers();
    clearCellMetaCache();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.createElement('div') as unknown as HTMLElement;

    const makeInfo = (x: number, y: number) => ({
      x,
      y,
      terrain: 1,
      factionId: 2,
      colorId: 3,
      layers: 1,
      isCore: false,
      assimilationTicks: 0,
      canExecute: false,
      costAp: 1,
      needsWarConfirm: false,
    });
    let currentInfo = makeInfo(10, 10);
    const metaSpy = vi.spyOn(api, 'getCellMeta');
    const season = {
      season_id: 1,
      phase: 'active',
      tick_number: 1,
      next_tick_unix: 0,
    } as Parameters<typeof HoverInspectorPanel>[0]['season'];
    const baseProps = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => currentInfo as never,
      factionMap: new Map(),
      user: null,
      season,
      actionMode: 0 as const,
      paintColorId: 1,
      availableAp: 10,
      maxLayers: 10,
      assimilationReq: 10,
      assimilationMaxDist: 10,
      overseasAssimilationMaxDist: 5,
      tickUnit: 'Tick',
      tickShortUnit: 'T',
      enemyNormalMult: 2,
      enemyCoreMult: 3,
      onCopyCoordLink: vi.fn(),
      onClearSelection: vi.fn(),
      onTogglePinFaction: vi.fn(),
      onExecuteSelected: vi.fn(),
    };

    try {
      // 1. ホバーで (10,10) が失敗 → ホバー中は自動再試行しない
      metaSpy.mockRejectedValueOnce(new Error('network fail'));
      act(() => {
        render(h(HoverInspectorPanel, { ...baseProps, selectedCell: null }), root);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(200);
      });
      expect(metaSpy).toHaveBeenCalledTimes(1);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10_000);
      });
      expect(metaSpy).toHaveBeenCalledTimes(1);

      // 2. 同じ (10,10) を明示選択へ切替 → 新しい試行として即座に再取得して成功する
      metaSpy.mockResolvedValueOnce({
        x: 10,
        y: 10,
        faction_id: 2,
        season_id: 1,
        is_core: false,
        painter_username: 'alice',
      } as never);
      act(() => {
        render(h(HoverInspectorPanel, { ...baseProps, selectedCell: { x: 10, y: 10 } }), root);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10);
      });
      expect(metaSpy).toHaveBeenCalledTimes(2);

      // 3. 選択中 (11,10) で連続失敗 → 初回 + 自動再試行3回 (計4回) で上限到達し停止する
      metaSpy.mockClear();
      metaSpy.mockRejectedValue(new Error('server busy'));
      currentInfo = makeInfo(11, 10);
      act(() => {
        render(h(HoverInspectorPanel, { ...baseProps, selectedCell: { x: 11, y: 10 } }), root);
      });
      for (const waitMs of [10, 1500, 3000, 4500]) {
        await act(async () => {
          await vi.advanceTimersByTimeAsync(waitMs);
        });
      }
      expect(metaSpy).toHaveBeenCalledTimes(4);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(20_000);
      });
      expect(metaSpy).toHaveBeenCalledTimes(4);

      // 4. 別マス (12,10) を経て (11,10) を再選択 → 新しい試行として再取得できる
      metaSpy.mockClear();
      metaSpy.mockResolvedValue({
        x: 12,
        y: 10,
        faction_id: 2,
        season_id: 1,
        is_core: false,
        painter_username: 'bob',
      } as never);
      currentInfo = makeInfo(12, 10);
      act(() => {
        render(h(HoverInspectorPanel, { ...baseProps, selectedCell: { x: 12, y: 10 } }), root);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10);
      });
      expect(metaSpy).toHaveBeenCalledTimes(1);

      metaSpy.mockResolvedValueOnce({
        x: 11,
        y: 10,
        faction_id: 2,
        season_id: 1,
        is_core: false,
        painter_username: 'charlie',
      } as never);
      currentInfo = makeInfo(11, 10);
      act(() => {
        render(h(HoverInspectorPanel, { ...baseProps, selectedCell: { x: 11, y: 10 } }), root);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10);
      });
      expect(metaSpy).toHaveBeenCalledTimes(2);
      expect(metaSpy).toHaveBeenLastCalledWith(11, 10, expect.any(AbortSignal));
    } finally {
      render(null, root);
      vi.useRealTimers();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });
});

describe('HoverInspectorPanel 所有勢力の同盟名表示', () => {
  const findByClass = (node: unknown, className: string): HTMLElement | null => {
    const el = node as { className?: string; childNodes?: unknown[] };
    if (typeof el.className === 'string' && el.className.split(/\s+/).includes(className)) {
      return el as unknown as HTMLElement;
    }
    for (const child of el.childNodes ?? []) {
      const found = findByClass(child, className);
      if (found) return found;
    }
    return null;
  };

  it('PC版では所有勢力ラベルに勢力名のみ表示し、同盟名はツールチップに出す', () => {
    mockIsMobile = false;
    mockIsTouchUi = false;
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.createElement('div') as unknown as HTMLElement;
    const cell = { x: 2, y: 3, terrain: 1, factionId: 7, isCore: false };
    const factionMap = new Map([[7, { id: 7, name: '赤帝国', color_id: 1 }]]);
    const alliances = [{ id: 1, name: '北部同盟', color_id: 2, members: [7] }];
    const baseProps = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => cell,
      selectedCell: null,
      factionMap,
      alliances,
      season: { season_id: 1 },
      user: null,
      onTogglePinFaction: vi.fn(),
    } as unknown as Parameters<typeof HoverInspectorPanel>[0];

    try {
      act(() => render(h(HoverInspectorPanel, baseProps), root));
      const alliedBtn = findByClass(root, 'faction-link-btn');
      expect(alliedBtn).not.toBeNull();
      expect(alliedBtn!.textContent).toBe('赤帝国');
      expect(alliedBtn!.textContent).not.toContain('北部同盟');
      expect(alliedBtn!.getAttribute('title')).toBe(
        '赤帝国 · 同盟: 北部同盟（選ぶとこの勢力の領土をハイライト固定）'
      );

      act(() => render(h(HoverInspectorPanel, { ...baseProps, alliances: [] }), root));
      const soloBtn = findByClass(root, 'faction-link-btn');
      expect(soloBtn).not.toBeNull();
      expect(soloBtn!.textContent).toBe('赤帝国');
      expect(soloBtn!.getAttribute('title')).toBe(
        '赤帝国（選ぶとこの勢力の領土をハイライト固定）'
      );
    } finally {
      render(null, root);
      clearCellMetaCache();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('スマホ・タッチ版では所有勢力ラベルに元の同盟名表示を残す', () => {
    mockIsMobile = false;
    mockIsTouchUi = true;
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.createElement('div') as unknown as HTMLElement;
    const cell = { x: 2, y: 3, terrain: 1, factionId: 7, isCore: false };
    const factionMap = new Map([[7, { id: 7, name: '赤帝国', color_id: 1 }]]);
    const alliances = [{ id: 1, name: '北部同盟', color_id: 2, members: [7] }];
    const baseProps = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => cell,
      selectedCell: null,
      factionMap,
      alliances,
      season: { season_id: 1 },
      user: null,
      onTogglePinFaction: vi.fn(),
    } as unknown as Parameters<typeof HoverInspectorPanel>[0];

    try {
      act(() => render(h(HoverInspectorPanel, baseProps), root));
      const alliedBtn = findByClass(root, 'faction-link-btn');
      expect(alliedBtn).not.toBeNull();
      expect(alliedBtn!.textContent).toBe('赤帝国 ／ 北部同盟');
      expect(alliedBtn!.getAttribute('title')).toBe(
        '赤帝国 · 同盟: 北部同盟（選ぶとこの勢力の領土をハイライト固定）'
      );

      act(() => render(h(HoverInspectorPanel, { ...baseProps, alliances: [] }), root));
      const soloBtn = findByClass(root, 'faction-link-btn');
      expect(soloBtn).not.toBeNull();
      expect(soloBtn!.textContent).toBe('赤帝国');
      expect(soloBtn!.getAttribute('title')).toBe(
        '赤帝国（選ぶとこの勢力の領土をハイライト固定）'
      );
    } finally {
      mockIsMobile = false;
      mockIsTouchUi = false;
      render(null, root);
      clearCellMetaCache();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  });

  it('中核マスの開発度は項目名「開発度」と開発値のみを表示し、詳細ツールチップでは現行ルール(40)の中核産出を使う', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.createElement('div') as unknown as HTMLElement;
    const cell = {
      x: 1,
      y: 2,
      terrain: 1,
      factionId: 7,
      isCore: true,
      development: 3,
      incomePerTick: 10, // Worker が既定ルールで算出した古い暫定値
    };
    const baseProps = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => cell,
      selectedCell: cell,
      factionMap: new Map([[7, { id: 7, name: '赤帝国', color_id: 1 }]]),
      alliances: [],
      season: {
        season_id: 1,
        game_rules: {
          dev1_core_point_income: 40,
          point_settlement_interval_ticks: 10,
        },
      },
      user: null,
      onTogglePinFaction: vi.fn(),
    } as unknown as Parameters<typeof HoverInspectorPanel>[0];

    const meta = vi.spyOn(api, 'getCellMeta').mockResolvedValue({
      season_id: 1, x: 1, y: 2, faction_id: 7, is_core: true,
      development: 2, settlement_income: 111, next_dev_ap_cost: 100,
      painter_user_id: 1, painter_username: 'alice',
    });
    try {
      act(() => render(h(HoverInspectorPanel, baseProps), root));
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(meta).toHaveBeenCalledOnce();
      const allStrong = (node: unknown): HTMLElement[] => {
        const el = node as { tagName?: string; childNodes?: unknown[] };
        const result: HTMLElement[] = [];
        if (typeof el.tagName === 'string' && el.tagName.toLowerCase() === 'strong') {
          result.push(el as unknown as HTMLElement);
        }
        for (const child of el.childNodes ?? []) {
          result.push(...allStrong(child));
        }
        return result;
      };
      expect(root.textContent).toContain('開発度3');
      expect(root.textContent).not.toContain('開発 / 決算産出');
      const devStrong = allStrong(root).find((el) => el.textContent === '3');
      expect(devStrong).toBeDefined();
      expect(devStrong!.getAttribute('title')).toContain('+200');
      expect(devStrong!.getAttribute('title')).not.toContain('+10');
      expect(devStrong!.getAttribute('title')).toContain('次 150AP');
      cell.development = 0;
      act(() => render(h(HoverInspectorPanel, { ...baseProps, getActiveInfo: () => cell as never }), root));
      expect(root.textContent).toContain('開発度同期中');
      expect(root.textContent).not.toContain('開発度1');
    } finally {
      render(null, root);
      clearCellMetaCache();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });

  it('占領地では開発度を非表示にし、維持費のみをシンプルに表示する', async () => {
    vi.useFakeTimers();
    const doc = new FakeDocument();
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', globalThis);
    const root = doc.createElement('div') as unknown as HTMLElement;
    const cell = {
      x: 3,
      y: 4,
      terrain: 1,
      factionId: 7,
      isCore: false,
      development: 1,
    };
    const baseProps = {
      subscribeInspect: () => () => {},
      getActiveInfo: () => cell,
      selectedCell: cell,
      factionMap: new Map([[7, { id: 7, name: '赤帝国', color_id: 1 }]]),
      alliances: [],
      season: {
        season_id: 1,
        point_unit: 'pt',
        game_rules: {
          point_settlement_interval_ticks: 10,
        },
      },
      user: null,
      onTogglePinFaction: vi.fn(),
    } as unknown as Parameters<typeof HoverInspectorPanel>[0];

    const fetchMeta = vi.spyOn(api, 'getCellMeta').mockResolvedValue({
      season_id: 1,
      x: 3,
      y: 4,
      faction_id: 7,
      is_core: false,
      painter_user_id: 1,
      painter_username: 'alice',
      settlement_upkeep: 1200,
    });

    try {
      act(() => render(h(HoverInspectorPanel, baseProps), root));
      expect(root.textContent).toContain('維持費計算中...');
      expect(root.textContent).not.toContain('開発度');
      expect(root.textContent).not.toContain('開発 / 維持費');
      expect(root.textContent).not.toContain('開発不可');

      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(fetchMeta).toHaveBeenCalledTimes(1);
      expect(root.textContent).toContain('維持費-1.2K pt');
      expect(root.textContent).not.toContain('/10T');
      expect(root.textContent).not.toContain('維持費 -1.2K');
      expect(root.textContent).not.toContain('開発度');
      expect(root.textContent).not.toContain('開発不可');
    } finally {
      render(null, root);
      clearCellMetaCache();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });
});

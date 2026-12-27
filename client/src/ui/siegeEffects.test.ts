import { describe, expect, it, vi } from 'vitest';
import { drawMapEffects } from './drawMapEffects';
import type { EncirclementActiveMap, EncirclementTicksMap } from '../shared/encirclement';
import { FactionSummary, PALETTE_HEX } from '../shared/protocol';
import {
  areSpansVisibleInCamera,
  buildCollapseFxItems,
  COLLAPSE_FX_DURATION_MS,
  diffActiveEncirclementTransitions,
  diffEncirclementTransitions,
  drawOngoingSiegeOverlay,
  drawSiegeFx,
  ENCIRCLEMENT_FX_DURATION_MS,
  extractActiveSiegeClusters,
  extractSiegeClusters,
  getCachedSiegeClusters,
  getCachedSupplyCutClusters, registerSupplyShape,
  resolveVisibleOngoingSiege,
  isCurrentSiegeFx,
  isPointVisibleInCamera,
} from './siegeEffects';

function createMockCtx() {
  return {
    save: vi.fn(),
    restore: vi.fn(),
    closePath: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    arc: vi.fn(),
    rect: vi.fn(),
    roundRect: vi.fn(),
    fill: vi.fn(),
    stroke: vi.fn(),
    fillRect: vi.fn(),
    strokeText: vi.fn(),
    fillText: vi.fn(),
    setLineDash: vi.fn(),
    createPattern: vi.fn(() => null),
    measureText: vi.fn((text: string) => ({ width: text.length * 7 })),
    globalAlpha: 1,
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    lineCap: 'butt',
    lineJoin: 'miter',
    lineDashOffset: 0,
    font: '',
    textAlign: 'left',
    textBaseline: 'alphabetic',
  } as unknown as CanvasRenderingContext2D;
}

describe('siegeEffects', () => {
  it('extractSiegeClusters は所有者別・連結成分別にクラスターと外周エッジを構築する', () => {
    const bw = 10;
    const bh = 10;
    const map: EncirclementTicksMap = new Map([
      // 勢力1: (2,2) と (3,2) の2マス連結（外周6辺）
      [2 * bw + 2, { ownerFactionId: 1, ticks: 1 }],
      [2 * bw + 3, { ownerFactionId: 1, ticks: 2 }],
      // 勢力2: (4,2) 隣接しているが別勢力なので別クラスター（外周4辺）
      [2 * bw + 4, { ownerFactionId: 2, ticks: 1 }],
      // 勢力1: (8,8) 飛び地（外周4辺）
      [8 * bw + 8, { ownerFactionId: 1, ticks: 1 }],
    ]);

    const clusters = extractSiegeClusters(map, bw, bh, 3);
    expect(clusters).toHaveLength(3);

    const twoCell = clusters.find((c) => c.cellCount === 2)!;
    expect(twoCell.ownerFactionId).toBe(1);
    expect(twoCell.maxTicks).toBe(2);
    expect(twoCell.isCritical).toBe(true); // 3 Tick 陥落で 2 Tick 経過は臨界
    expect(twoCell.edges.length).toBe(6 * 4);
    expect(twoCell.spans).toEqual([[2, 2, 3]]);
    expect(twoCell.centerX).toBeCloseTo(3.0);
    expect(twoCell.centerY).toBeCloseTo(2.5);

    const otherOwner = clusters.find((c) => c.ownerFactionId === 2)!;
    expect(otherOwner.cellCount).toBe(1);
    expect(otherOwner.isCritical).toBe(false);
    expect(otherOwner.edges.length).toBe(4 * 4);
  });

  it('getCachedSiegeClusters は version 一致時にキャッシュを再利用し、変更時に再計算する', () => {
    const map: EncirclementTicksMap = new Map([[12, { ownerFactionId: 1, ticks: 1 }]]);
    const c1 = getCachedSiegeClusters(map, 1, 10, 10, 3);
    const c2 = getCachedSiegeClusters(map, 1, 10, 10, 3);
    expect(c2).toBe(c1);

    map.set(13, { ownerFactionId: 1, ticks: 1 });
    const c3 = getCachedSiegeClusters(map, 2, 10, 10, 3);
    expect(c3).not.toBe(c1);
    expect(c3[0].cellCount).toBe(2);
  });

  it('diffEncirclementTransitions は新規包囲・進行のみを抽出し不変・解除は無視する', () => {
    const bw = 10;
    const prev: EncirclementTicksMap = new Map([
      [1 * bw + 1, { ownerFactionId: 1, ticks: 1 }], // 不変
      [1 * bw + 5, { ownerFactionId: 1, ticks: 1 }], // 解除される
      [4 * bw + 4, { ownerFactionId: 2, ticks: 1 }], // 進行する (1 -> 2)
    ]);
    const next: EncirclementTicksMap = new Map([
      [1 * bw + 1, { ownerFactionId: 1, ticks: 1 }], // 不変
      [4 * bw + 4, { ownerFactionId: 2, ticks: 2 }], // 進行 (臨界)
      [7 * bw + 7, { ownerFactionId: 3, ticks: 1 }], // 新規
    ]);

    const items = diffEncirclementTransitions(prev, next, bw, 10, 3, 5000);
    expect(items).toHaveLength(2);
    expect(items.every((i) => i.kind === 'encircled')).toBe(true);
    expect(items.every((i) => i.durationMs === ENCIRCLEMENT_FX_DURATION_MS)).toBe(true);

    const progressed = items.find((i) => i.minX === 4 && i.minY === 4)!;
    expect(progressed.label).toBe('陥落間近!');
    expect(progressed.color).toBe('#ef4444');

    const added = items.find((i) => i.minX === 7 && i.minY === 7)!;
    expect(added.label).toBe('包囲!');
    expect(added.color).toBe('#f59e0b');
  });

  it('buildCollapseFxItems は被害/攻撃判定・連結分割・色解決を正しく行う', () => {
    const factionMap = new Map<number, FactionSummary>([
      [1, { id: 1, name: '包囲国', color_id: 4 } as FactionSummary],
    ]);

    // 自勢力が被害側 (victim = 2)
    const victimRes = buildCollapseFxItems(
      [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          capturing_color_id: 4,
          captured_count: 5,
          cells: [
            [10, 10],
            [11, 10],
          ],
        },
      ],
      32,
      32,
      factionMap,
      2,
      1000
    );
    expect(victimRes.hasMyVictim).toBe(true);
    expect(victimRes.hasMyCapture).toBe(false);
    expect(victimRes.items).toHaveLength(1);
    expect(victimRes.items[0].kind).toBe('collapse');
    expect(victimRes.items[0].durationMs).toBe(COLLAPSE_FX_DURATION_MS);
    expect(victimRes.items[0].isVictim).toBe(true);
    expect(victimRes.items[0].label).toBe('包囲陥落 -2（一部表示・合計 -5）');
    expect(victimRes.items[0].color).toBe(PALETTE_HEX[4]);

    // 自勢力が攻撃側 (capturing = 1) で飛び地2箇所が同時陥落
    const capRes = buildCollapseFxItems(
      [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 3,
          cells: [
            [2, 2],
            [3, 2],
            [20, 20],
          ],
        },
      ],
      32,
      32,
      factionMap,
      1,
      1000
    );
    expect(capRes.hasMyVictim).toBe(false);
    expect(capRes.hasMyCapture).toBe(true);
    expect(capRes.items).toHaveLength(2);
    expect(capRes.items[0].label).toBe('包囲陥落! +2');
    expect(capRes.items[1].label).toBe('包囲陥落! +1');
  });

  it('isPointVisibleInCamera はビューポート内外を正しく判定する', () => {
    const cam = { cx: 50, cy: 50, zoom: 10 };
    expect(isPointVisibleInCamera(52, 48, cam, 200, 200)).toBe(true);
    expect(isPointVisibleInCamera(90, 50, cam, 200, 200)).toBe(false);
  });

  it('drawOngoingSiegeOverlay と drawSiegeFx がエラーなく描画を実行する', () => {
    const ctx = createMockCtx();
    const cam = { cx: 10, cy: 10, zoom: 16 };
    const map: EncirclementTicksMap = new Map([
      [10 * 32 + 10, { ownerFactionId: 2, ticks: 2 }],
      [10 * 32 + 11, { ownerFactionId: 2, ticks: 2 }],
    ]);
    const clusters = extractSiegeClusters(map, 32, 32, 3);
    drawOngoingSiegeOverlay(ctx, cam, 400, 300, clusters, 3, 2500, false);
    expect(ctx.fillRect).toHaveBeenCalled();
    expect(ctx.stroke).toHaveBeenCalled();
    expect(ctx.fillText).toHaveBeenCalled();

    const { items } = buildCollapseFxItems(
      [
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
      32,
      32,
      null,
      1,
      2000
    );
    drawSiegeFx(ctx, cam, 400, 300, items, 2200, false);
    expect(ctx.arc).toHaveBeenCalled();
    expect(ctx.strokeText).toHaveBeenCalled();

    vi.mocked(ctx.arc).mockClear();
    const large = { ...items[0], cellCount: 500, radiusCells: 300 };
    drawSiegeFx(ctx, cam, 400, 300, [large], 3200, false);
    expect(vi.mocked(ctx.arc).mock.calls.length).toBeGreaterThan(0);
    for (const [, , radius] of vi.mocked(ctx.arc).mock.calls) expect(radius).toBeLessThanOrEqual(48);
  });

  it('大画面・高ズームでも塗り・領土変動・シーズン終了の輪が局所に収まる', () => {
    const ctx = createMockCtx();
    const cam = { cx: 0.5, cy: 0.5, zoom: 128 };
    const base = { x: 0, y: 0, color: '#fff', startedAt: 0, text: '' };
    for (const kind of ['claim', 'wave', 'victory'] as const) {
      vi.mocked(ctx.arc).mockClear();
      drawMapEffects(ctx, cam, 3840, 2160, [{ ...base, kind, strength: 500 }], 600, false);
      expect(ctx.arc).toHaveBeenCalledOnce();
      expect(vi.mocked(ctx.arc).mock.calls[0][2]).toBeLessThanOrEqual(kind === 'claim' ? 32 : 48);
    }
  });

  it.each([true, false])('L字の空白では停止し実セルへのパンで再開する supply=%s', supply => {
    const map: EncirclementTicksMap = new Map();
    for (let i = 0; i < 100; i++) {
      for (const key of [i, i * 100]) map.set(key, { ownerFactionId: 1, ticks: 1 });
    }
    const cache = {} as NonNullable<Parameters<typeof resolveVisibleOngoingSiege>[0]>;
    const ticks = supply ? new Map() : map;
    const visible = (cx: number) => resolveVisibleOngoingSiege(cache, { cx, cy: 80, zoom: 10 },
      100, 100, ticks, undefined, 1, 100, 100, 3, false, supply ? map : undefined, 10);
    expect(visible(80).hasVisibleSiege).toBe(false);
    expect(visible(80).hasVisibleSiege).toBe(false);
    expect(visible(1).hasVisibleSiege).toBe(true);
  });

  it('補給切れ 2/10 を包囲設定 3 の「陥落間近 2/3」と誤表示せず、陥落OFF時でも本物の包囲と同時表示する', () => {
    const bw = 20;
    const supplyCutMap: EncirclementTicksMap = new Map([[2 * bw + 2, { ownerFactionId: 1, ticks: 2 }]]);
    const activeMap: EncirclementActiveMap = new Map([[2 * bw + 12, 2]]);

    // 包囲陥落設定 3 でも補給切れ上限 10 として非臨界の「補給切れ 2/10」を表示し、本物の包囲「包囲中」も同時に出る
    const vis = resolveVisibleOngoingSiege(
      undefined,
      { cx: 7, cy: 2.5, zoom: 16 },
      400,
      200,
      new Map(),
      activeMap,
      1,
      bw,
      20,
      3,
      false,
      supplyCutMap,
      10
    );
    expect(vis.hasOngoingSiege).toBe(true);
    expect(vis.hasVisibleSiege).toBe(true);
    expect(vis.clusters).toHaveLength(2);
    const sc = getCachedSupplyCutClusters(supplyCutMap, 1, bw, 20, 10);
    expect(sc[0].kind).toBe('supply_cut');
    expect(sc[0].limitTicks).toBe(10);
    expect(sc[0].isCritical).toBe(false);

    const ctx = createMockCtx();
    drawOngoingSiegeOverlay(ctx, { cx: 7, cy: 2.5, zoom: 16 }, 400, 200, vis.clusters!, 3, 1000, false);
    expect(ctx.fillText).toHaveBeenCalledWith('補給切れ 2/10', expect.any(Number), expect.any(Number));
    expect(ctx.fillText).toHaveBeenCalledWith('包囲中', expect.any(Number), expect.any(Number));
    expect(ctx.fillText).not.toHaveBeenCalledWith('陥落間近 2/3', expect.any(Number), expect.any(Number));
  });

  it('陥落無効時の成立包囲表示は「包囲中」「包囲!」のみを出し臨界・陥落間近を出さない', () => {
    const bw = 10;
    const prev: EncirclementActiveMap = new Map();
    const next: EncirclementActiveMap = new Map([
      [2 * bw + 2, 1],
      [2 * bw + 3, 1],
    ]);
    const clusters = extractActiveSiegeClusters(next, bw, 10);
    expect(clusters).toHaveLength(1);
    expect(clusters[0].maxTicks).toBe(0);
    expect(clusters[0].isCritical).toBe(false);

    const ctx = createMockCtx();
    drawOngoingSiegeOverlay(ctx, { cx: 3, cy: 2.5, zoom: 16 }, 300, 200, clusters, 0, 1000, false);
    expect(ctx.fillText).toHaveBeenCalledWith('包囲中', expect.any(Number), expect.any(Number));

    const fx = diffActiveEncirclementTransitions(prev, next, bw, 10, 1000);
    expect(fx).toHaveLength(1);
    expect(fx[0].label).toBe('包囲!');
    expect(fx[0].color).toBe('#f59e0b');
    // 変化なしなら再発生しない
    expect(diffActiveEncirclementTransitions(next, next, bw, 10, 2000)).toHaveLength(0);
  });

  it('斜めにつながった13マスを1つの成分としてまとめつつ輪郭辺は上下左右で抽出する', () => {
    const bw = 20;
    const bh = 20;
    const map: EncirclementTicksMap = new Map();
    for (let i = 0; i < 13; i++) {
      map.set(i * bw + i, { ownerFactionId: 2, ticks: 1 });
    }
    const clusters = extractSiegeClusters(map, bw, bh, 5);
    expect(clusters).toHaveLength(1);
    expect(clusters[0].cellCount).toBe(13);
    // 斜め13マスは上下左右の隣接辺を持たないため 13 * 4 = 52 辺
    expect(clusters[0].edges.length).toBe(13 * 4 * 4);

    // 陥落側でも1クラスターとして +13 で表示され、上限12で打ち切られない
    const cells = Array.from({ length: 13 }, (_, i) => [i, i]);
    const res = buildCollapseFxItems(
      [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 13,
          cells,
        },
      ],
      bw,
      bh,
      null,
      1,
      1000
    );
    expect(res.items).toHaveLength(1);
    expect(res.items[0].label).toBe('包囲陥落! +13');
  });

  it('離れた500+100マスのうち500マスだけが座標に残る切り詰めバッチで600マスを単一地点扱いしない', () => {
    const bw = 60;
    const bh = 60;
    const cells: Array<[number, number]> = [];
    for (let y = 0; y < 20; y++) {
      for (let x = 0; x < 25; x++) {
        cells.push([x, y]); // 500マス連結領域
      }
    }
    const capRes = buildCollapseFxItems(
      [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 600, // 別地点に+100マスあるためバッチ合計は600
          cells,
        },
      ],
      bw,
      bh,
      null,
      1,
      1000
    );
    expect(capRes.items).toHaveLength(1);
    expect(capRes.items[0].label).toBe('包囲陥落! +500（一部表示・合計 +600）');

    const victimRes = buildCollapseFxItems(
      [
        {
          victim_faction_id: 2,
          capturing_faction_id: 1,
          captured_count: 600,
          cells,
        },
      ],
      bw,
      bh,
      null,
      2,
      1000
    );
    expect(victimRes.items).toHaveLength(1);
    expect(victimRes.items[0].label).toBe('包囲陥落 -500（一部表示・合計 -600）');
  });

  it('areSpansVisibleInCamera は長い領土の端だけが見える時に true、凹んだ領土の重心だけが見える時に false を返す', () => {
    // 長い横長領土 y=10, x=0..100（重心 x=50.5, y=10.5）
    const longSpans: Array<[number, number, number]> = [[10, 0, 100]];
    // 端 x=0..5 だけが見えるカメラ
    expect(areSpansVisibleInCamera(longSpans, { cx: 2, cy: 10.5, zoom: 20 }, 100, 100)).toBe(true);
    // 完全に画面外
    expect(areSpansVisibleInCamera(longSpans, { cx: 50, cy: 40, zoom: 20 }, 100, 100)).toBe(false);

    // 凹んだ U 字型（外周が離れており重心付近 x=10, y=10 が空白）
    const concaveSpans: Array<[number, number, number]> = [
      [0, 0, 20],
      [1, 0, 0],
      [1, 20, 20],
      [10, 0, 0],
      [10, 20, 20],
    ];
    // 重心付近 (10, 6) だけを見る小さなビューポート
    expect(areSpansVisibleInCamera(concaveSpans, { cx: 10, cy: 6, zoom: 20 }, 100, 100)).toBe(false);
    // 右端の縦線 (20, 10) が見えるビューポート
    expect(areSpansVisibleInCamera(concaveSpans, { cx: 20, cy: 10, zoom: 20 }, 100, 100)).toBe(true);
  });
});

it('補給切れ1万セルは通常包囲20更新と残Tickだけの変更で形状を再構築しない', () => {
  const map = new Map<number, {ownerFactionId: number; ticks: number}>();
  for (let i = 0; i < 10000; i++) map.set(i, {ownerFactionId: 1, ticks: 2});
  const stats = { geometryBuilds: 0, spanBuilds: 0, edgeBuilds: 0, tickUpdates: 0,
    cacheHits: 0, transitionSpanBuilds: 0, transitionSpanReuses: 0 };
  registerSupplyShape(map);
  const read = (m: typeof map, v: number) => getCachedSupplyCutClusters(m, v, 1000, 500, 10, stats);
  const first = read(map, 1);
  for (let i = 2; i <= 21; i++) expect(read(map, i)).toBe(first);
  const next = new Map(map);
  next.set(0, {ownerFactionId: 1, ticks: 9});
  registerSupplyShape(next, map);
  expect(read(next, 22)[0].isCritical).toBe(true);
  expect(stats).toMatchObject({spanBuilds: 1, edgeBuilds: 1, tickUpdates: 1, cacheHits: 20});
  next.delete(0);
  expect(read(next, 23)[0].isCritical).toBe(false);
  const changed = new Map(next);
  changed.set(1, {ownerFactionId: 2, ticks: 1});
  registerSupplyShape(changed);
  expect(read(changed, 24)).toHaveLength(2);
  expect(stats.spanBuilds).toBe(4);
});

it('解囲した範囲の演出だけを終了し、別の包囲と陥落を保持する', () => {
  const active = new Map([[0, 2], [1, 2], [7, 3]]);
  const [first, other] = diffActiveEncirclementTransitions(null, active, 4, 2, 0);
  active.delete(1);
  expect(isCurrentSiegeFx(first, 4, new Map(), active)).toBe(false);
  expect(isCurrentSiegeFx(other, 4, new Map(), active)).toBe(true);
  expect(isCurrentSiegeFx({ ...first, kind: 'collapse' }, 4, new Map())).toBe(true);
  const ticks = new Map([[0, { ownerFactionId: 2, ticks: 2 }]]);
  const [fx] = diffEncirclementTransitions(new Map(), ticks, 4, 2, 5, 0);
  expect(isCurrentSiegeFx(fx, 4, ticks)).toBe(true);
  expect(isCurrentSiegeFx(fx, 4, new Map())).toBe(false);
});

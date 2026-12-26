import { describe, expect, it } from 'vitest';
import { CELL_BYTES } from './protocol';
import {
  buildCessionSeaCache,
  CessionSelectionIndex,
  canAcceptCession,
  canManageOutgoingCession,
  collectAllFactionCellKeys,
  collectConnectedFactionCluster,
  collectConnectedFactionClusterTargets,
  collectFactionCellKeysInRect,
  collectFactionsAdjacentToFaction,
  compressCellKeysToSpans,
  computeSeaRegionIds,
  computeSpansBoundsAndCount,
  countFactionTerritoryAndCores,
  filterActiveFactionSpans,
  formatAnnexationMembers,
  formatDraftAnnexationMembers,
  hasCoastalCellInKeys,
  isIncomingCessionForFaction,
  isOutgoingCessionForFaction,
  summarizeCessionSelection,
} from './cession';

it('50万マス中10万選択の差分編集は集合を再走査せず全量集計と一致する', () => {
  const w = 1000, h = 500;
  const cells = new Uint8Array(w * h * CELL_BYTES);
  const keys = new Set<number>();
  for (let k = 0; k < 100_000; k++) {
    cells[k * CELL_BYTES] = 1;
    cells[k * CELL_BYTES + 4] = 1;
    keys.add(k);
  }
  cells[3] = 1;
  cells[100_000 * CELL_BYTES] = 1;
  cells[100_000 * CELL_BYTES + 4] = 2;
  let sea = buildCessionSeaCache(cells, w, undefined, h);
  let index = new CessionSelectionIndex(cells, w, h, 1, sea);
  const compare = (changed: Iterable<number>) => {
    const totals = countFactionTerritoryAndCores(cells, w, 1, h);
    const spans = index.update(keys, changed);
    expect(index.summary(totals)).toEqual(summarizeCessionSelection(cells, w, keys, 1, totals, sea, h));
    expect(spans).toEqual(filterActiveFactionSpans(cells, w, keys, 1, h));
    return spans;
  };
  const initial = compare(keys);
  keys.delete(0);
  const single = compare([0]);
  expect(single[1]).toBe(initial[1]);
  expect(index.update(keys, [0])).toBe(single);
  keys.add(0);
  compare([0]);
  keys.delete(99_999);
  compare([99_999]);
  cells[4] = 3;
  sea = buildCessionSeaCache(cells, w, undefined, h);
  index = new CessionSelectionIndex(cells, w, h, 1, sea);
  compare(keys);
  keys.clear();
  index = new CessionSelectionIndex(cells, w, h, 1, sea);
  expect(compare(keys)).toEqual([]);
});

describe('併合人数の確認', () => {
  it('提案は相手が受取側、要求は自勢力が受取側になる', () => {
    expect(formatDraftAnnexationMembers('offer', 2, 1, 3)).toBe('受取1人＋移籍2人＝3人／上限3人');
    expect(formatDraftAnnexationMembers('request', 2, 1, 2)).toBe('受取2人＋移籍1人＝3人／上限2人（1人超過）');
  });

  it('人数や上限が不明なら補完しない', () => {
    expect(formatDraftAnnexationMembers('request', 2, undefined, 0)).toBe('受取2人＋移籍未確認＝未確認／上限無制限');
    expect(formatAnnexationMembers({ member_count: 1 })).toBe('受取未確認＋移籍1人＝未確認／上限未確認');
  });

  it('再確認では詳細の最新人数と上限を使う', () => {
    const detail = { member_count: 2, to_member_count: 1, faction_max_members: 0 };
    expect(formatAnnexationMembers(detail)).toBe('受取1人＋移籍2人＝3人／上限無制限');
    expect(formatAnnexationMembers({ ...detail, to_member_count: 2, faction_max_members: 3 }))
      .toBe('受取2人＋移籍2人＝4人／上限3人（1人超過）');
  });
});

function createRawBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  // 全マスを陸地に初期化
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1;
  }
  return buf;
}

function setCell(
  raw: Uint8Array,
  size: number,
  x: number,
  y: number,
  factionId: number,
  isCore = false,
  isLand = true
) {
  const off = (y * size + x) * CELL_BYTES;
  raw[off] = isLand ? 1 : 0;
  raw[off + 3] = isCore ? 1 : 0;
  raw[off + 4] = factionId & 0xff;
  raw[off + 5] = (factionId >> 8) & 0xff;
}

describe('cession utilities', () => {
  it('中核がない勢力は部分割譲できず、全領土の併合は選択できる', () => {
    const raw = createRawBoard(2);
    setCell(raw, 2, 0, 0, 1);
    setCell(raw, 2, 1, 0, 1);
    expect(summarizeCessionSelection(raw, 2, new Set([0]), 1).wouldLoseAllCoresOnPartial).toBe(true);
    expect(summarizeCessionSelection(raw, 2, new Set([0, 1]), 1).wouldLoseAllCoresOnPartial).toBe(false);
  });

  it('compressCellKeysToSpans / computeSpansBoundsAndCount は連続区間を正しく圧縮・集計する', () => {
    const size = 20;
    const keys = new Set([
      2 * size + 3,
      2 * size + 4,
      2 * size + 5,
      2 * size + 8,
      5 * size + 1,
    ]);
    const spans = compressCellKeysToSpans(keys, size);
    expect(spans).toEqual([
      [2, 3, 5],
      [2, 8, 8],
      [5, 1, 1],
    ]);
    expect(computeSpansBoundsAndCount(spans, size)).toEqual({
      cellCount: 5,
      bbox: [1, 2, 8, 5],
    });
  });

  it('collectConnectedFactionCluster は8近傍陸続きの自勢力領土のみを抽出する', () => {
    const size = 10;
    const raw = createRawBoard(size);
    // 勢力1のクラスタA（斜め接続含む）
    setCell(raw, size, 1, 1, 1, true);
    setCell(raw, size, 2, 2, 1, false);
    setCell(raw, size, 3, 2, 1, false);
    // 離れた飛び地クラスタB
    setCell(raw, size, 7, 7, 1, false);
    // 他勢力2
    setCell(raw, size, 2, 1, 2, true);

    const cluster = collectConnectedFactionCluster(raw, size, 1, 1, 1);
    expect(new Set(cluster)).toEqual(new Set([1 * size + 1, 2 * size + 2, 2 * size + 3]));

    const all = collectAllFactionCellKeys(raw, size, 1);
    expect(all.size).toBe(4);
  });

  it('collectFactionCellKeysInRect と summarizeCessionSelection は中核数と併合判定を正しく算出する', () => {
    const size = 10;
    const raw = createRawBoard(size);
    setCell(raw, size, 1, 1, 5, true);
    setCell(raw, size, 2, 1, 5, false);
    setCell(raw, size, 8, 8, 5, true);
    setCell(raw, size, 1, 2, 9, true); // 他勢力

    const rectKeys = collectFactionCellKeysInRect(raw, size, 0, 0, 3, 3, 5);
    expect(new Set(rectKeys)).toEqual(new Set([1 * size + 1, 1 * size + 2]));

    const partial = summarizeCessionSelection(raw, size, new Set(rectKeys), 5);
    expect(partial).toEqual({
      selectedCount: 2,
      selectedCoreCount: 1,
      totalTerritory: 3,
      totalCores: 2,
      isAnnexation: false,
      wouldLoseAllCoresOnPartial: false,
      bbox: [1, 1, 2, 1],
      adjacentFactionIds: [9],
    });

    const allCoresOnlyKeys = new Set([1 * size + 1, 8 * size + 8]);
    const allCoresPartial = summarizeCessionSelection(raw, size, allCoresOnlyKeys, 5);
    expect(allCoresPartial.isAnnexation).toBe(false);
    expect(allCoresPartial.wouldLoseAllCoresOnPartial).toBe(true);

    const allKeys = collectAllFactionCellKeys(raw, size, 5);
    const annex = summarizeCessionSelection(raw, size, allKeys, 5);
    expect(annex.isAnnexation).toBe(true);
    expect(annex.wouldLoseAllCoresOnPartial).toBe(false);
    expect(annex.selectedCount).toBe(3);
    expect(annex.selectedCoreCount).toBe(2);

    // knownTotals 指定時も非選択セルへの全盤面走査なしで同一サマリが得られること
    const knownFast = summarizeCessionSelection(raw, size, new Set(rectKeys), 5, {
      totalTerritory: 3,
      totalCores: 2,
    });
    expect(knownFast).toEqual(partial);
  });

  it('summarizeCessionSelection は選択マスに8近傍で接する勢力のみ抽出する', () => {
    const size = 10;
    const raw = createRawBoard(size);
    // 自勢力1: (0,0), (1,0), (5,5)
    setCell(raw, size, 0, 0, 1, true);
    setCell(raw, size, 1, 0, 1, false);
    setCell(raw, size, 5, 5, 1, false);
    // 勢力3: (2,1) — (1,0) と斜め8近傍隣接
    setCell(raw, size, 2, 1, 3, true);
    // 勢力2: (0,1) — (0,0) と上下8近傍隣接
    setCell(raw, size, 0, 1, 2, true);
    // 勢力4: (4,5) は海マス（陸地のみ隣接対象）
    setCell(raw, size, 4, 5, 4, true, false);
    // 勢力7: (6,4) — (5,5) と斜め隣接（(5,5) が非選択のときは含まれない）
    setCell(raw, size, 6, 4, 7, true);
    // 勢力9: (9,9) — 1マスも接していない
    setCell(raw, size, 9, 9, 9, true);

    expect(summarizeCessionSelection(raw, size, new Set(), 1).adjacentFactionIds).toEqual([]);
    // (0,0) のみ選択 -> 勢力2 のみ（(1,0) が未選択なので勢力3は含まない）
    const onlyCorner = new Set([0]);
    expect(summarizeCessionSelection(raw, size, onlyCorner, 1).adjacentFactionIds).toEqual([2]);
    // (5,5) のみ選択 -> 海マス勢力4 は除外され勢力7 のみ
    const onlyCenter = new Set([5 * size + 5]);
    expect(
      summarizeCessionSelection(raw, size, onlyCenter, 1, { totalTerritory: 3, totalCores: 1 })
        .adjacentFactionIds
    ).toEqual([7]);
    // 全選択 -> 昇順 [2, 3, 7]
    const allKeys = collectAllFactionCellKeys(raw, size, 1);
    expect(summarizeCessionSelection(raw, size, allKeys, 1).adjacentFactionIds).toEqual([2, 3, 7]);
  });

  it('collectFactionsAdjacentToFaction と方向・権限ヘルパーは割譲要求を正しく判定する', () => {
    const size = 8;
    const raw = createRawBoard(size);
    setCell(raw, size, 2, 2, 1, true);
    setCell(raw, size, 3, 3, 5, false); // 斜め隣接
    setCell(raw, size, 1, 2, 2, false); // 横隣接
    setCell(raw, size, 2, 1, 4, false, false); // 海マスは除外
    setCell(raw, size, 7, 7, 9, true); // 非隣接

    expect(collectFactionsAdjacentToFaction(raw, size, 1)).toEqual([2, 5]);
    expect(collectFactionsAdjacentToFaction(raw, size, 0)).toEqual([]);

    const offer = { from_faction_id: 2, to_faction_id: 1, direction: 'offer' as const };
    expect(isIncomingCessionForFaction(offer, 1)).toBe(true);
    expect(isOutgoingCessionForFaction(offer, 1)).toBe(false);
    expect(isOutgoingCessionForFaction(offer, 2)).toBe(true);

    const request = { from_faction_id: 2, to_faction_id: 1, direction: 'request' as const };
    // 要求は from(割譲元=2) にとって受信、to(要求元=1) にとって送信中
    expect(isIncomingCessionForFaction(request, 2)).toBe(true);
    expect(isIncomingCessionForFaction(request, 1)).toBe(false);
    expect(isOutgoingCessionForFaction(request, 1)).toBe(true);
    expect(isOutgoingCessionForFaction(request, 2)).toBe(false);

    // 併合要求の承認は勢力主のみ可、部分要求・提案は副主も可
    expect(canAcceptCession({ direction: 'request', mode: 'all' }, false, true)).toBe(false);
    expect(canAcceptCession({ direction: 'request', mode: 'all' }, true, false)).toBe(true);
    expect(canAcceptCession({ direction: 'request', mode: 'partial' }, false, true)).toBe(true);
    expect(canAcceptCession({ direction: 'offer', mode: 'all' }, false, true)).toBe(true);
    expect(canAcceptCession({ direction: 'offer', mode: 'partial' }, false, false)).toBe(false);

    // 送信・取り下げは自勢力の併合提案のみ勢力主限定、それ以外は副主も可、一般メンバーは不可
    expect(canManageOutgoingCession({ direction: 'offer', mode: 'all' }, true, false)).toBe(true);
    expect(canManageOutgoingCession({ direction: 'offer', mode: 'all' }, false, true)).toBe(false);
    expect(canManageOutgoingCession({ direction: 'offer', mode: 'partial' }, false, true)).toBe(true);
    expect(canManageOutgoingCession({ direction: 'request', mode: 'all' }, false, true)).toBe(true);
    expect(canManageOutgoingCession({ direction: 'request', mode: 'partial' }, false, true)).toBe(true);
    expect(canManageOutgoingCession({ direction: 'request', mode: 'all' }, false, false)).toBe(false);
    expect(canManageOutgoingCession({ direction: 'offer', mode: 'partial' }, false, false)).toBe(false);
  });

  it('filterActiveFactionSpans は所有権喪失セルや海マスを除外し有効セルのみをスパン圧縮する', () => {
    const size = 8;
    const raw = createRawBoard(size);
    setCell(raw, size, 1, 2, 3, false, true);
    setCell(raw, size, 2, 2, 3, false, true);
    setCell(raw, size, 3, 2, 5, false, true); // 他勢力へ奪取済み
    setCell(raw, size, 4, 2, 3, false, true);
    setCell(raw, size, 5, 2, 3, false, false); // 海マス
    setCell(raw, size, 1, 4, 0, false, true); // 空き地

    const selected = new Set([
      2 * size + 1,
      2 * size + 2,
      2 * size + 3,
      2 * size + 4,
      2 * size + 5,
      4 * size + 1,
    ]);
    expect(filterActiveFactionSpans(raw, size, selected, 3)).toEqual([
      [2, 1, 2],
      [2, 4, 4],
    ]);
    expect(filterActiveFactionSpans(raw, size, new Set(), 3)).toEqual([]);
  });

  it('knownTotals 指定時は全盤面走査せず総数を受け継ぎつつ選択セルの併合・中核・隣接を正確に集計する', () => {
    const size = 8;
    const raw = createRawBoard(size);
    setCell(raw, size, 1, 1, 2, true, true);
    setCell(raw, size, 2, 1, 2, false, true);
    setCell(raw, size, 3, 1, 9, false, true);
    const selected = new Set([1 * size + 1, 1 * size + 2]);

    const summary = summarizeCessionSelection(raw, size, selected, 2, {
      totalTerritory: 5,
      totalCores: 1,
    });
    expect(summary.selectedCount).toBe(2);
    expect(summary.selectedCoreCount).toBe(1);
    expect(summary.totalTerritory).toBe(5);
    expect(summary.totalCores).toBe(1);
    expect(summary.isAnnexation).toBe(false);
    expect(summary.wouldLoseAllCoresOnPartial).toBe(true);
    expect(summary.adjacentFactionIds).toEqual([9]);

    // 切り詰められた rawCells でも collectConnectedFactionCluster は安全に空配列を返す
    expect(collectConnectedFactionCluster(new Uint8Array(8), size, 1, 1, 2)).toEqual([]);
  });

  it('海越え沿岸判定は同一海域に4近傍で接する勢力を抽出し、内陸のみ・別海域・斜め海のみを除外する', () => {
    const size = 16;
    // 海なし盤面では computeSeaRegionIds が null を返す
    const landOnly = createRawBoard(size);
    expect(computeSeaRegionIds(landOnly, size)).toBeNull();

    // 海で初期化した上で2島 + 斜め1px陸壁で隔てられた内陸湖を構築
    const raw = new Uint8Array(size * size * CELL_BYTES);
    const setTerrain = (x: number, y: number, isLand: boolean) => {
      raw[(y * size + x) * CELL_BYTES] = isLand ? 1 : 0;
    };
    // 島A: x=1..=4, y=1..=4
    for (let y = 1; y <= 4; y++) {
      for (let x = 1; x <= 4; x++) setTerrain(x, y, true);
    }
    // 島B: x=7..=10, y=1..=4
    for (let y = 1; y <= 4; y++) {
      for (let x = 7; x <= 10; x++) setTerrain(x, y, true);
    }
    // 島C（内陸湖つき）: x=9..=15, y=9..=15（中央 (12,12) が内陸湖）
    for (let y = 9; y <= 15; y++) {
      for (let x = 9; x <= 15; x++) setTerrain(x, y, true);
    }
    setTerrain(12, 12, false); // 内陸湖
    // 小池島D（斜め海のみ検証用）: x=1..=5, y=10..=14（中央 (3,12) が小池）
    for (let y = 10; y <= 14; y++) {
      for (let x = 1; x <= 5; x++) setTerrain(x, y, true);
    }
    setTerrain(3, 12, false);

    const seaIds = computeSeaRegionIds(raw, size);
    expect(seaIds).not.toBeNull();
    // 外海 (0,0) と 内陸湖 (12,12) と 小池 (3,12) がすべて異なる海域IDであること
    const outerSeaId = seaIds![0];
    const lakeSeaId = seaIds![12 * size + 12];
    const pondSeaId = seaIds![12 * size + 3];
    expect(outerSeaId).toBeGreaterThan(0);
    expect(lakeSeaId).toBeGreaterThan(0);
    expect(pondSeaId).toBeGreaterThan(0);
    expect(lakeSeaId).not.toBe(outerSeaId);
    expect(pondSeaId).not.toBe(lakeSeaId);
    expect(pondSeaId).not.toBe(outerSeaId);

    // 勢力1（島A）: 内陸 (2,2), 外海沿岸 (4,2)
    setCell(raw, size, 2, 2, 1, true, true);
    setCell(raw, size, 4, 2, 1, false, true);
    // 勢力2（島B）: 外海沿岸 (7,2), 内陸 (8,2)
    setCell(raw, size, 7, 2, 2, true, true);
    setCell(raw, size, 8, 2, 2, false, true);
    // 勢力3（島Bの内陸のみ）: (9,3)
    setCell(raw, size, 9, 3, 3, true, true);
    // 勢力4（島Cの内陸湖に4近傍で接する）: (11,12)
    setCell(raw, size, 11, 12, 4, true, true);
    // 勢力5（島Cの内陸湖に4近傍で接する別勢力）: (13,12)
    setCell(raw, size, 13, 12, 5, true, true);
    // 勢力6（小池 (3,12) と斜め8近傍のみで4近傍はすべて陸地）: (2,11)
    setCell(raw, size, 2, 11, 6, true, true);
    // 勢力7（小池 (3,12) に4近傍で接し、勢力6とは非隣接）: (3,13)
    setCell(raw, size, 3, 13, 7, true, true);

    const cache = buildCessionSeaCache(raw, size, seaIds);

    // 勢力1から接続可能: 同一外海の沿岸を持つ勢力2のみ（内陸のみの3、別海域の4/5/6/7は除外）
    expect(collectFactionsAdjacentToFaction(raw, size, 1)).toEqual([2]);
    expect(collectFactionsAdjacentToFaction(raw, size, 1, cache)).toEqual([2]);
    // 勢力4（内陸湖沿岸）からは同一湖の勢力5のみ
    expect(collectFactionsAdjacentToFaction(raw, size, 4)).toEqual([5]);
    expect(collectFactionsAdjacentToFaction(raw, size, 4, cache)).toEqual([5]);
    // 勢力6（4近傍がすべて陸・小池と斜めのみ接）からは小池沿岸の勢力7へ接続不可
    expect(collectFactionsAdjacentToFaction(raw, size, 6)).toEqual([]);
    expect(collectFactionsAdjacentToFaction(raw, size, 6, cache)).toEqual([]);

    // summarizeCessionSelection: 内陸 (2,2) のみ選択時は海越え不可（adjacentFactionIds = []）
    const inlandOnly = new Set([2 * size + 2]);
    for (const totals of [undefined, { totalTerritory: 2, totalCores: 1 }]) {
      for (const c of [undefined, cache]) {
        expect(
          summarizeCessionSelection(raw, size, inlandOnly, 1, totals, c).adjacentFactionIds
        ).toEqual([]);
      }
    }

    // 沿岸 (4,2) を含めて選択すると勢力2が接続先として返る
    const withCoast = new Set([2 * size + 2, 2 * size + 4]);
    for (const totals of [undefined, { totalTerritory: 2, totalCores: 1 }]) {
      for (const c of [undefined, cache]) {
        expect(
          summarizeCessionSelection(raw, size, withCoast, 1, totals, c).adjacentFactionIds
        ).toEqual([2]);
      }
    }

    // hasCoastalCellInKeys は内陸のみで false、沿岸を含むと true、海なし (seaIds=null) で false
    expect(hasCoastalCellInKeys(raw, size, inlandOnly, 1, seaIds)).toBe(false);
    expect(hasCoastalCellInKeys(raw, size, withCoast, 1, seaIds)).toBe(true);
    expect(hasCoastalCellInKeys(raw, size, withCoast, 1, null)).toBe(false);

    // summarizeCessionSelection に seaCache=null を明示指定時はフォールバックBFSを行わず8近傍隣接のみ返す
    expect(
      summarizeCessionSelection(raw, size, withCoast, 1, undefined, null).adjacentFactionIds
    ).toEqual([]);
  });

  it('countFactionTerritoryAndCores は最新盤面から指定勢力の総領土・総中核を正確に集計する', () => {
    const size = 6;
    const raw = createRawBoard(size);
    setCell(raw, size, 1, 1, 4, true, true);
    setCell(raw, size, 2, 1, 4, false, true);
    setCell(raw, size, 3, 1, 4, true, false); // 海は除外
    setCell(raw, size, 4, 1, 5, true, true); // 他勢力は除外

    expect(countFactionTerritoryAndCores(raw, size, 4)).toEqual({
      totalTerritory: 2,
      totalCores: 1,
    });
    expect(countFactionTerritoryAndCores(raw, size, 5)).toEqual({
      totalTerritory: 1,
      totalCores: 1,
    });
    expect(countFactionTerritoryAndCores(raw, size, 0)).toEqual({
      totalTerritory: 0,
      totalCores: 0,
    });
    expect(countFactionTerritoryAndCores(new Uint8Array(8), size, 4)).toEqual({
      totalTerritory: 0,
      totalCores: 0,
    });
  });

  it('長方形盤面 (12x6) で x >= boardHeight の選択セル集計とスパン圧縮が正しく動作する', () => {
    const bw = 12;
    const bh = 6;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    for (let i = 0; i < bw * bh; i++) raw[i * CELL_BYTES] = 1;
    setCell(raw, bw, 9, 5, 1, true, true);
    setCell(raw, bw, 10, 5, 1, false, true);
    setCell(raw, bw, 11, 5, 2, true, true);

    const selected = new Set([5 * bw + 10]);
    const summary = summarizeCessionSelection(raw, bw, selected, 1, undefined, null, bh);
    expect(summary.selectedCount).toBe(1);
    expect(summary.totalTerritory).toBe(2);
    expect(summary.adjacentFactionIds).toEqual([2]);
    expect(summary.bbox).toEqual([10, 5, 10, 5]);
    expect(compressCellKeysToSpans(new Set([5 * bw + 9, 5 * bw + 10]), bw, bh)).toEqual([[5, 9, 10]]);
  });

  it('collectConnectedFactionClusterTargets は非選択領土経由の選択を回収しつつ別成分を保持する', () => {
    const bw = 6;
    const bh = 4;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    // 成分A: (0,0)-(1,0)-(2,0) が勢力1。(1,0) は非選択。
    setCell(raw, bw, 0, 0, 1, false, true);
    setCell(raw, bw, 1, 0, 1, false, true);
    setCell(raw, bw, 2, 0, 1, false, true);
    // 成分B（別成分）: (5,3) が勢力1
    setCell(raw, bw, 5, 3, 1, false, true);
    const targets = new Set([0, 2, 3 * bw + 5]);
    const found = collectConnectedFactionClusterTargets(raw, bw, 0, 0, 1, targets, bh);
    expect(found.sort((a, b) => a - b)).toEqual([0, 2]);
  });

  it('collectConnectedFactionClusterTargets は1マス対象で即座に終了する', () => {
    const bw = 4;
    const bh = 4;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    setCell(raw, bw, 1, 1, 2, false, true);
    const found = collectConnectedFactionClusterTargets(raw, bw, 1, 1, 2, new Set([5]), bh);
    expect(found).toEqual([5]);
  });
});

it('疎な選択解除では全域矩形でも対象の陸地だけを読む', () => {
  let visits = 0;
  const data = new Uint8Array(500000*CELL_BYTES);
  for (let k=0;k<100000;k++) { data[k*CELL_BYTES]=1; data[k*CELL_BYTES+4]=1; }
  const raw = new Proxy(data,{ get(a,k) {
    if (typeof k === 'string' && Number(k)%CELL_BYTES === 0) visits++;
    return Reflect.get(a,k);
  }});
  const keys = new Set([1001]);
  expect(collectConnectedFactionCluster(raw,1000,1,1,1,500).length).toBe(100000);
  expect(visits).toBeGreaterThanOrEqual(100000);
  visits = 0;
  expect(collectFactionCellKeysInRect(raw,1000,0,0,999,499,1,500)).toHaveLength(100000);
  expect(visits).toBe(500000);
  visits = 0;
  expect(collectConnectedFactionClusterTargets(raw,1000,1,1,1,keys,500)).toEqual([1001]);
  expect(visits).toBe(1);
  expect(collectFactionCellKeysInRect(raw,1000,0,0,999,499,1,500,keys,true)).toEqual([1001]);
  expect(visits).toBe(2);
  data[1001*CELL_BYTES+3]=1;
  expect(collectFactionCellKeysInRect(raw,1000,0,0,999,499,1,500,keys,true)).toEqual([]);
});

import { describe, expect, it } from 'vitest';
import {
  clearEncirclementFactionCache,
  applyAttackDiscount,
  applyAttackDiscountTotal,
  buildEncirclementTicksMap,
  buildWarAdjacencyMap,
  computeEffectiveEncirclementDiscountPct,
  createEncirclementScanCache,
  findNearestOverseasCoastalCells,
  getCellEncirclementTicks,
  isCellEncircled,
  isCellSupplied,
  pruneEncirclementTicksOnCellBytes,
} from './encirclement';
import { CELL_BYTES } from './protocol';

function makeLandBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1; // land
  }
  return buf;
}

function setCell(
  buf: Uint8Array,
  size: number,
  x: number,
  y: number,
  opts: { terrain?: number; factionId?: number; layers?: number; isCore?: boolean }
): void {
  const off = (y * size + x) * CELL_BYTES;
  if (opts.terrain !== undefined) buf[off] = opts.terrain;
  if (opts.layers !== undefined) buf[off + 2] = opts.layers;
  if (opts.isCore !== undefined) {
    buf[off + 3] = opts.isCore ? buf[off + 3] | 0x01 : buf[off + 3] & ~0x01;
  }
  if (opts.factionId !== undefined) {
    buf[off + 4] = opts.factionId & 0xff;
    buf[off + 5] = (opts.factionId >> 8) & 0xff;
  }
}

it('共同参戦港だけで補給する2万マスを一度だけ探索し、港と外交の変更を反映する', () => {
  const cells = new Uint8Array(500_000 * CELL_BYTES);
  const cache = createEncirclementScanCache(1000, 500);
  for (let i = 0; i < 20_000; i++) setCell(cells, 1000, i % 1000, Math.floor(i / 1000),
    { terrain: 1, factionId: 1 });
  setCell(cells, 1000, 5, 20, { terrain: 1, factionId: 2 });
  setCell(cells, 1000, 5, 30, { terrain: 1, factionId: 3, isCore: true });
  for (let y = 40; y < 43; y++) for (let x = 4; x <= 6; x++) {
    setCell(cells, 1000, x, y, { terrain: 1, factionId: 0 });
  }
  setCell(cells, 1000, 5, 41, { factionId: 1, isCore: true });
  let visits = 0;
  const query = (x: number, active = true) => isCellSupplied(cells, 1000, x, 0, 1, cache,
    500, undefined, undefined, undefined, () => visits++, active ? { '1:2': [1, 3] } : {});
  for (let i = 0; i < 100; i++) expect(query(i)).toBe(true);
  expect(visits).toBe(20_000);
  expect(query(0, false)).toBe(false);
  setCell(cells, 1000, 5, 30, { factionId: 0, isCore: false });
  clearEncirclementFactionCache(cache, 3);
  expect(query(0)).toBe(false);
  setCell(cells, 1000, 5, 30, { factionId: 3, isCore: true });
  clearEncirclementFactionCache(cache, 3);
  expect(query(0)).toBe(true);
});

describe('applyAttackDiscount', () => {
  it('サーバー側と同一の四捨五入・最小1APルールで計算する', () => {
    expect(applyAttackDiscount(10, 30)).toBe(7);
    expect(applyAttackDiscount(5, 30)).toBe(4);
    expect(applyAttackDiscount(4, 30)).toBe(3);
    expect(applyAttackDiscount(3, 30)).toBe(2);
    expect(applyAttackDiscount(2, 30)).toBe(1);
    expect(applyAttackDiscount(1, 30)).toBe(1);
    expect(applyAttackDiscount(10, 0)).toBe(10);
    expect(applyAttackDiscount(10, 90)).toBe(1);
    expect(applyAttackDiscount(100, 90)).toBe(10);
    expect(applyAttackDiscountTotal(0, 30)).toBe(0);
    expect(applyAttackDiscountTotal(1, 30)).toBe(1);
    expect(applyAttackDiscountTotal(10, 30)).toBe(7);
    expect(applyAttackDiscountTotal(20, 30)).toBe(14);
    expect(applyAttackDiscountTotal(100000, 30)).toBe(70000);
  });

  it('包囲経過 Tick 数に応じた段階割引率をサーバーと同一仕様で計算する', () => {
    expect(computeEffectiveEncirclementDiscountPct(45, 0, 10)).toBe(0);
    expect(computeEffectiveEncirclementDiscountPct(45, 1, 10)).toBe(5);
    expect(computeEffectiveEncirclementDiscountPct(45, 5, 10)).toBe(25);
    expect(computeEffectiveEncirclementDiscountPct(45, 9, 10)).toBe(45);
    expect(computeEffectiveEncirclementDiscountPct(45, 12, 10)).toBe(45);
    expect(computeEffectiveEncirclementDiscountPct(30, 0, 5)).toBe(0);
    expect(computeEffectiveEncirclementDiscountPct(30, 1, 5)).toBe(8);
    expect(computeEffectiveEncirclementDiscountPct(30, 2, 5)).toBe(15);
    expect(computeEffectiveEncirclementDiscountPct(30, 3, 5)).toBe(23);
    expect(computeEffectiveEncirclementDiscountPct(30, 4, 5)).toBe(30);
    expect(computeEffectiveEncirclementDiscountPct(30, 0, 0)).toBe(30);
    expect(computeEffectiveEncirclementDiscountPct(30, 0, 1)).toBe(0);
    expect(computeEffectiveEncirclementDiscountPct(30, 1, 1)).toBe(0);
    expect(computeEffectiveEncirclementDiscountPct(0, 5, 10)).toBe(0);

    const ticksMap = buildEncirclementTicksMap([[12, 2, 3]]);
    expect(getCellEncirclementTicks(ticksMap, 12, 2)).toBe(3);
    expect(getCellEncirclementTicks(ticksMap, 12, 3)).toBe(0);
    expect(getCellEncirclementTicks(ticksMap, 99, 2)).toBe(0);

    // 同一勢力の通常マスのまま（重ね塗り・色変更）は維持され、所有者変化や中核化で削除される
    const sameOwnerCell = new Uint8Array(CELL_BYTES);
    sameOwnerCell[0] = 1; // land
    sameOwnerCell[4] = 2; // faction 2
    expect(pruneEncirclementTicksOnCellBytes(ticksMap, 12, sameOwnerCell, 0)).toBe(false);
    expect(getCellEncirclementTicks(ticksMap, 12, 2)).toBe(3);

    const capturedCell = new Uint8Array(CELL_BYTES);
    capturedCell[0] = 1;
    capturedCell[4] = 1; // faction 1 が奪取
    expect(pruneEncirclementTicksOnCellBytes(ticksMap, 12, capturedCell, 0)).toBe(true);
    // その後勢力2が奪還しても古い包囲経過は復活しない
    expect(getCellEncirclementTicks(ticksMap, 12, 2)).toBe(0);

    const coreMap = buildEncirclementTicksMap([[15, 2, 4]]);
    const coreCell = new Uint8Array(CELL_BYTES);
    coreCell[0] = 1;
    coreCell[3] = 1; // core
    coreCell[4] = 2;
    expect(pruneEncirclementTicksOnCellBytes(coreMap, 15, coreCell, 0)).toBe(true);
    expect(getCellEncirclementTicks(coreMap, 15, 2)).toBe(0);
  });
});

describe('isCellEncircled', () => {
  it('戦争中の敵勢力に8近傍完全包囲された非中核クラスタを包囲と判定する', () => {
    const size = 10;
    const buf = makeLandBoard(size);
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, size, 4 + dx, 4 + dy, { factionId: 1, layers: 1 });
      }
    }
    setCell(buf, size, 4, 4, { factionId: 2, layers: 5, isCore: false });

    const wars = buildWarAdjacencyMap([[1, 2]]);
    expect(isCellEncircled(buf, size, 4, 4, wars)).toBe(true);

    // 戦争中でなければ非包囲
    const noWars = buildWarAdjacencyMap([]);
    expect(isCellEncircled(buf, size, 4, 4, noWars)).toBe(false);

    // 中核マスなら非包囲
    setCell(buf, size, 4, 4, { isCore: true });
    expect(isCellEncircled(buf, size, 4, 4, wars)).toBe(false);

    // 空き地が1マスでも隣接すれば非包囲
    setCell(buf, size, 4, 4, { isCore: false });
    setCell(buf, size, 5, 5, { factionId: 0, layers: 0 });
    expect(isCellEncircled(buf, size, 4, 4, wars)).toBe(false);
  });

  it('発進港からの海上補給線がある場合は非包囲、ない場合は包囲と判定する', () => {
    const size = 10;
    const buf = makeLandBoard(size);
    // y=2 の行を海にする
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { terrain: 0, factionId: 0 });
    }
    // 敵勢力2の沿岸孤立マス (4, 3) の陸側5近傍を勢力1で包囲
    setCell(buf, size, 4, 3, { factionId: 2, layers: 4 });
    setCell(buf, size, 3, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 5, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 3, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 4, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 5, 4, { factionId: 1, layers: 1 });

    const wars = buildWarAdjacencyMap([[1, 2]]);
    // まだ発進港がないので包囲成立
    expect(isCellEncircled(buf, size, 4, 3, wars, createEncirclementScanCache(size))).toBe(true);

    // 対岸 (4, 1) に勢力2の中核を置くと、同じ海域(y=2)経由で海上補給線が通り非包囲
    setCell(buf, size, 4, 1, { factionId: 2, layers: 1, isCore: true });
    expect(isCellEncircled(buf, size, 4, 3, wars, createEncirclementScanCache(size))).toBe(false);
  });

  it('virtualOwned で敵の発進港を奪うと海上補給線が遮断され、キャッシュは汚染されない', () => {
    const size = 10;
    const buf = makeLandBoard(size);
    // y=2 の行を海にする
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { terrain: 0, factionId: 0 });
    }
    // 敵勢力2の沿岸孤立マス (4, 3) の陸側5近傍を勢力1で包囲し、対岸 (4, 1) に勢力2の中核を配置
    setCell(buf, size, 4, 3, { factionId: 2, layers: 4 });
    setCell(buf, size, 3, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 5, 3, { factionId: 1, layers: 1 });
    setCell(buf, size, 3, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 4, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 5, 4, { factionId: 1, layers: 1 });
    setCell(buf, size, 4, 1, { factionId: 2, layers: 1, isCore: true });

    const wars = buildWarAdjacencyMap([[1, 2]]);
    const cache = createEncirclementScanCache(size);

    // 通常時は対岸中核からの海上補給線により非包囲（発進港キャッシュを構築）
    expect(isCellEncircled(buf, size, 4, 3, wars, cache)).toBe(false);
    const cachedPortSeas = cache.portSeasByFaction.get(2);
    expect(cachedPortSeas?.size).toBe(1);

    // 対岸の敵中核 (4, 1) を仮想所有で奪うと海上補給線が切れて包囲成立
    expect(
      isCellEncircled(buf, size, 4, 3, wars, cache, {
        keys: new Set([1 * size + 4]),
        factionId: 1,
      })
    ).toBe(true);

    // 同じキャッシュで通常判定を再実行しても汚染されておらず非包囲のまま
    expect(isCellEncircled(buf, size, 4, 3, wars, cache)).toBe(false);
    expect(cache.portSeasByFaction.get(2)).toBe(cachedPortSeas);

    // 対象勢力に無関係な空き地 (8, 8) のみを仮想所有に含めた場合はキャッシュが再利用される
    expect(
      isCellEncircled(buf, size, 4, 3, wars, cache, {
        keys: new Set([8 * size + 8]),
        factionId: 1,
      })
    ).toBe(false);
    expect(cache.portSeasByFaction.get(2)).toBe(cachedPortSeas);

    // 同一勢力への virtualOwned は除外せず通常通り非包囲（海上補給あり）と判定される
    expect(
      isCellEncircled(buf, size, 4, 3, wars, cache, {
        keys: new Set([1 * size + 4]),
        factionId: 2,
      })
    ).toBe(false);
  });

  it('virtualPortSeasMemo does not collide on distinct 2-cell subsets with identical count and index sum', () => {
    const size = 12;
    const buf = makeLandBoard(size);
    // y=4 の行を海にする
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 4, { terrain: 0, factionId: 0 });
    }
    // 南岸の孤立敵マス (5, 5) を勢力1で陸側包囲
    setCell(buf, size, 5, 5, { factionId: 2, layers: 2 });
    setCell(buf, size, 4, 5, { factionId: 1, layers: 1 });
    setCell(buf, size, 6, 5, { factionId: 1, layers: 1 });
    setCell(buf, size, 4, 6, { factionId: 1, layers: 1 });
    setCell(buf, size, 5, 6, { factionId: 1, layers: 1 });
    setCell(buf, size, 6, 6, { factionId: 1, layers: 1 });

    // 北岸に勢力2の中核 (5, 1) と 2×2 ブロック (4..5, 2..3) を配置し、港は (5, 3) のみ海 y=4 に接する
    // ただし (4, 3) は空き地（非所有）ではなく勢力2所有だが y=4 を (4, 4) のみ陸にして港を (5, 3) だけに限定する
    setCell(buf, size, 4, 4, { terrain: 1, factionId: 1, layers: 1 });
    setCell(buf, size, 5, 1, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, size, 4, 2, { factionId: 2, layers: 1 });
    setCell(buf, size, 5, 2, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 3, { factionId: 2, layers: 1 });
    setCell(buf, size, 5, 3, { factionId: 2, layers: 1 });

    const wars = buildWarAdjacencyMap([[1, 2]]);
    const cache = createEncirclementScanCache(size);

    // 対角ペアA: {(4,2), (5,3)} は唯一の港 (5,3) を奪うため包囲成立 (true)
    const pairA = new Set([2 * size + 4, 3 * size + 5]);
    // 対角ペアB: {(5,2), (4,3)} は count=2 かつ sum がペアAと完全一致するが、
    // 中核 (5,1) -> (4,2) -> (5,3) が8近傍で繋がるため海上補給が残り非包囲 (false)
    const pairB = new Set([2 * size + 5, 3 * size + 4]);
    expect(
      [...pairA].reduce((a, b) => a + b, 0)
    ).toBe([...pairB].reduce((a, b) => a + b, 0));

    expect(isCellEncircled(buf, size, 5, 5, wars, cache, { keys: pairA, factionId: 1 })).toBe(true);
    expect(isCellEncircled(buf, size, 5, 5, wars, cache, { keys: pairB, factionId: 1 })).toBe(false);
  });

  it('長方形盤面 (12x6) で x >= boardHeight の右端敵マス包囲を正しく判定する', () => {
    const bw = 12;
    const bh = 6;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    for (let i = 0; i < bw * bh; i++) buf[i * CELL_BYTES] = 1;
    // (10, 4) の敵マスを周囲8近傍すべて勢力1で包囲
    setCell(buf, bw, 10, 4, { factionId: 2, layers: 2 });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setCell(buf, bw, 10 + dx, 4 + dy, { factionId: 1, layers: 1, isCore: dx === -1 && dy === -1 });
      }
    }
    const wars = buildWarAdjacencyMap([[1, 2]]);
    const cache = createEncirclementScanCache(bw, bh);
    expect(isCellEncircled(buf, bw, 10, 4, wars, cache, undefined, bh)).toBe(true);
    expect(isCellEncircled(buf, bw, 10, 6, wars, cache, undefined, bh)).toBe(false);
  });

  it('resolveChunkIndex 設定時も海上補給・沿岸探索が全盤面走査と一致する', () => {
    const bw = 100;
    const bh = 100;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    // 左上島 (2,2)-(3,2) が勢力2の中核＋沿岸、右端島 (95,95) が勢力2の飛び地、間はすべて海 (0)
    setCell(buf, bw, 2, 2, { factionId: 2, layers: 1, isCore: true });
    setCell(buf, bw, 3, 2, { factionId: 2, layers: 1, isCore: false });
    setCell(buf, bw, 95, 95, { factionId: 2, layers: 1, isCore: false });
    const wars = buildWarAdjacencyMap([[1, 2]]);

    const plainCache = createEncirclementScanCache(bw, bh);
    const indexedCache = createEncirclementScanCache(bw, bh);
    indexedCache.resolveChunkIndex = () => ({
      chunkSize: 50,
      chunksX: 2,
      factionChunks: new Map([[2, new Set([0, 3])]]),
      factionCoreChunks: new Map([[2, new Set([0])]]),
    });

    // 同一海域越しに中核港と繋がるため非包囲 (false) で一致する
    expect(isCellEncircled(buf, bw, 95, 95, wars, plainCache, undefined, bh)).toBe(false);
    expect(isCellEncircled(buf, bw, 95, 95, wars, indexedCache, undefined, bh)).toBe(false);
  });

  it('findNearestOverseasCoastalCells は多数の沿岸セルでチャンクバケット枝刈りしても最寄り港と同距離タイを正確に返す', () => {
    const bw = 160;
    const bh = 160;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    // y=1 の全行（160マス、海 y=2 に面する）を勢力1の沿岸として配置（COASTAL_BUCKET_MIN_CELLS=64 超）
    for (let x = 0; x < bw; x++) {
      setCell(buf, bw, x, 1, { terrain: 1, factionId: 1, layers: 1 });
    }
    // 対岸の敵島 (80, 10) を配置し、(79..81, 1) を抜いて左右対称の同距離タイを検証する
    setCell(buf, bw, 80, 10, { terrain: 1, factionId: 2, layers: 1 });
    // (79..81, 1) を抜いて、左右対称の (78, 1) と (82, 1) が距離9の同距離タイになる盤面にする
    for (let x = 79; x <= 81; x++) {
      buf[(1 * bw + x) * CELL_BYTES] = 0;
    }
    const cache = createEncirclementScanCache(bw, bh);
    const res = findNearestOverseasCoastalCells(buf, bw, 80, 10, 1, cache, undefined, bh);
    expect(res).not.toBeNull();
    expect(res!.dist).toBe(9);
    // チェビシェフ距離 max(|px-80|, |1-10|=9) == 9 なので x=71..78 および x=82..89 の計16港がすべて距離9のタイ
    expect(res!.ports.length).toBe(16);
    expect(res!.ports.some((p) => p.x === 78 && p.y === 1)).toBe(true);
    expect(res!.ports.some((p) => p.x === 82 && p.y === 1)).toBe(true);
    expect(cache.coastalBucketsByFaction?.get(1)?.size).toBeGreaterThan(0);
  });

  it('参戦同盟の発進港からの海上補給線がある場合は非包囲、ない場合は包囲と判定する', () => {
    const bw = 6;
    const bh = 6;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    // y=2 のみ海、他は陸
    for (let y = 0; y < bh; y++) {
      if (y === 2) continue;
      for (let x = 0; x < bw; x++) {
        setCell(buf, bw, x, y, { terrain: 1, factionId: 0, layers: 0 });
      }
    }
    // 勢力2 の沿岸橋頭堡 (2, 3) を勢力1 で包囲
    for (let y = 3; y <= 4; y++) {
      for (let x = 1; x <= 3; x++) {
        setCell(buf, bw, x, y, { terrain: 1, factionId: 1, layers: 1 });
      }
    }
    setCell(buf, bw, 2, 3, { terrain: 1, factionId: 2, layers: 1 });
    // 対岸 (4, 1) に参戦同盟（勢力3）の中核（発進港）を配置
    setCell(buf, bw, 4, 1, { terrain: 1, factionId: 3, isCore: true, layers: 1 });

    const wars = new Map<number, Set<number>>([
      [1, new Set([2, 3])],
      [2, new Set([1])],
      [3, new Set([1])],
    ]);
    const cache = createEncirclementScanCache(bw, bh);

    // supplyAllies なし: 自勢力の発進港がないため包囲 (true)
    expect(isCellEncircled(buf, bw, 2, 3, wars, cache, undefined, bh)).toBe(true);
    // 隣接する敵勢力1に対する参戦同盟（勢力3）の発進港から海上補給線が通り非包囲 (false)
    expect(isCellEncircled(buf, bw, 2, 3, wars, cache, undefined, bh, { '2:1': [3] })).toBe(false);
    // 隣接していない別勢力(勢力9)に対する参戦同盟しかいない場合は包囲のまま (true)
    expect(isCellEncircled(buf, bw, 2, 3, wars, cache, undefined, bh, { '2:9': [3] })).toBe(true);
  });

  it('複数の敵に囲まれている場合は同一の敵同盟のみ包囲成立し、独立した敵同士なら非包囲になる', () => {
    const bw = 5;
    const bh = 5;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        setCell(buf, bw, x, y, { terrain: 1, factionId: 0, layers: 0 });
      }
    }
    // (2,2) 勢力2 を 勢力1 と 勢力3 で8近傍包囲
    setCell(buf, bw, 2, 2, { terrain: 1, factionId: 2, layers: 1 });
    for (let y = 1; y <= 3; y++) {
      for (let x = 1; x <= 3; x++) {
        if (x === 2 && y === 2) continue;
        setCell(buf, bw, x, y, { terrain: 1, factionId: x === 1 ? 3 : 1, layers: 1 });
      }
    }
    const wars = new Map<number, Set<number>>([
      [1, new Set([2])],
      [2, new Set([1, 3])],
      [3, new Set([2])],
    ]);
    const cache = createEncirclementScanCache(bw, bh);

    // 独立した敵同士（支援関係なし）: 非包囲
    expect(isCellEncircled(buf, bw, 2, 2, wars, cache, undefined, bh)).toBe(false);
    // 同じ敵同盟（対勢力2で共同参戦）: 包囲成立
    expect(
      isCellEncircled(buf, bw, 2, 2, wars, cache, undefined, bh, {
        '1:2': [1, 3],
        '3:2': [1, 3],
      })
    ).toBe(true);
    // さらに独立した敵勢力4が1マスだけ混ざると非包囲
    setCell(buf, bw, 3, 3, { terrain: 1, factionId: 4, layers: 1 });
    wars.get(2)!.add(4);
    wars.set(4, new Set([2]));
    expect(
      isCellEncircled(buf, bw, 2, 2, wars, cache, undefined, bh, {
        '1:2': [1, 3],
        '3:2': [1, 3],
      })
    ).toBe(false);
  });

  it('isCellSupplied は負キャッシュで 2 万マス孤立成分の反復 BFS を防ぐ', () => {
    const bw = 220;
    const bh = 120;
    const buf = new Uint8Array(bw * bh * CELL_BYTES);
    // 全面陸地にして、中核 (2,2) を孤立成分から分断する
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        setCell(buf, bw, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setCell(buf, bw, 2, 2, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    // 200x100 = 20,000 マスの孤立領 (10..210, 10..110)
    for (let y = 10; y < 110; y++) {
      for (let x = 10; x < 210; x++) {
        setCell(buf, bw, x, y, { terrain: 1, factionId: 1, layers: 1, isCore: false });
      }
    }
    const cache = createEncirclementScanCache(bw, bh);
    const unsupplied = new Set<number>();
    let visits = 0;
    for (let i = 0; i < 100; i++) {
      const ok = isCellSupplied(
        buf,
        bw,
        10 + i,
        50,
        1,
        cache,
        bh,
        undefined,
        undefined,
        unsupplied,
        () => {
          visits++;
        }
      );
      expect(ok).toBe(false);
    }
    // 1 回目の BFS (20,000) のみ走り、残り 99 回は O(1) で打ち切られる
    expect(visits).toBe(20000);
  });

  it('同盟領土経由で中核または発進港に到達できれば補給あり、孤立同盟のみなら補給なし', () => {
    const size = 10;
    const buf = makeLandBoard(size);
    // y=2 を海にする
    for (let x = 0; x < size; x++) {
      setCell(buf, size, x, 2, { terrain: 0, factionId: 0 });
    }
    // 勢力1の孤立占領地 (2, 5)
    setCell(buf, size, 2, 5, { factionId: 1, layers: 1 });
    // 同盟国(勢力2)の陸橋 (3, 5) -> (4, 5)
    setCell(buf, size, 3, 5, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 5, { factionId: 2, layers: 1 });
    // 勢力1の別の中核（経路外）
    setCell(buf, size, 8, 8, { factionId: 1, layers: 1, isCore: true });

    const support = { '1:0': [1, 2], '2:0': [1, 2] };
    // 同盟国側も孤立（中核も港もない）なら補給なし
    expect(isCellSupplied(buf, size, 2, 5, 1, createEncirclementScanCache(size), size, undefined, undefined, undefined, undefined, support)).toBe(false);

    // 同盟国側に中核を置くと同盟領土経由で補給あり
    setCell(buf, size, 5, 5, { factionId: 2, layers: 1, isCore: true });
    expect(isCellSupplied(buf, size, 2, 5, 1, createEncirclementScanCache(size), size, undefined, undefined, undefined, undefined, support)).toBe(true);
    // 同盟情報がない場合は補給なし
    expect(isCellSupplied(buf, size, 2, 5, 1, createEncirclementScanCache(size), size)).toBe(false);

    // 同盟中核を消して対岸(4,1)に同盟中核港＋陸橋を沿岸(4,3)へ伸ばすと、同盟領土＋同盟港経由で補給あり
    setCell(buf, size, 5, 5, { factionId: 0, isCore: false });
    setCell(buf, size, 4, 4, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 3, { factionId: 2, layers: 1 });
    setCell(buf, size, 4, 1, { factionId: 2, layers: 1, isCore: true });
    expect(isCellSupplied(buf, size, 2, 5, 1, createEncirclementScanCache(size), size, undefined, undefined, undefined, undefined, support)).toBe(true);
  });
});

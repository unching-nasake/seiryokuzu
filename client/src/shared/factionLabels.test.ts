import { describe, expect, it } from 'vitest';
import {
  buildFactionLabelScreenRect,
  placeFactionLabels,
  ClusterScanScratch,
  computeFactionLabelAlpha,
  computeFactionLabelAnchors,
  computeFactionLabelDrawMetrics,
  computeFactionLabelStrokeWidth,
  DEFAULT_ENCLAVE_LABEL_CONFIG,
  fitFactionLabelFontSize,
  isLabelRectOutsideViewport,
  MIN_COMPACT_FACTION_LABEL_FONT_SIZE,
  MIN_FACTION_LABEL_FONT_SIZE,
  resolveFactionLabelPlacement,
  shouldSkipOverlappingLabel,
  shouldSkipOverlappingSameFactionLabel,
} from './factionLabels';
import { CELL_BYTES, FactionClusterAnchor } from './protocol';

function createLandBoard(size: number): Uint8Array {
  const buf = new Uint8Array(size * size * CELL_BYTES);
  for (let i = 0; i < size * size; i++) {
    buf[i * CELL_BYTES] = 1; // 陸地
  }
  return buf;
}

function paintRect(
  buf: Uint8Array,
  boardSize: number,
  x1: number,
  y1: number,
  w: number,
  h: number,
  factionId: number,
  land = true
): void {
  for (let y = y1; y < y1 + h; y++) {
    for (let x = x1; x < x1 + w; x++) {
      const off = (y * boardSize + x) * CELL_BYTES;
      buf[off] = land ? 1 : 0;
      buf[off + 4] = factionId & 0xff;
      buf[off + 5] = (factionId >> 8) & 0xff;
    }
  }
}

describe('computeFactionLabelAnchors', () => {
  it('単一クラスタ勢力では isPrimary=true の1件のみ返す', () => {
    const sz = 20;
    const board = createLandBoard(sz);
    paintRect(board, sz, 4, 6, 6, 4, 1); // 24マス, center=(7, 8), span=6x4

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    expect(anchors[0]).toEqual({
      factionId: 1,
      centerX: 7,
      centerY: 8,
      cellCount: 24,
      spanW: 6,
      spanH: 4,
      isPrimary: true,
    });
  });

  it('最小マス数未満（24マス以下）の小飛び地は除外される', () => {
    const sz = 30;
    const board = createLandBoard(sz);
    paintRect(board, sz, 1, 1, 10, 8, 1); // メイン 80マス
    paintRect(board, sz, 20, 20, 6, 4, 1); // 飛び地 24マス (< 25)

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    expect(anchors[0].isPrimary).toBe(true);
    expect(anchors[0].cellCount).toBe(80);
  });

  it('細長い1〜2マス幅のクラスタは minEnclaveMinSpan により除外される', () => {
    const sz = 40;
    const board = createLandBoard(sz);
    paintRect(board, sz, 1, 1, 10, 10, 1); // メイン 100マス
    paintRect(board, sz, 5, 20, 30, 1, 1); // 30x1 = 30マス（幅1）
    paintRect(board, sz, 5, 25, 15, 2, 1); // 15x2 = 30マス（幅2）

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    expect(anchors[0].cellCount).toBe(100);
  });

  it('中小勢力でメイン領土の15%以上かつ最小条件を満たす飛び地が採用される', () => {
    const sz = 40;
    const board = createLandBoard(sz);
    paintRect(board, sz, 1, 1, 10, 8, 1); // メイン 80マス（15% = 12）
    paintRect(board, sz, 25, 25, 5, 5, 1); // 飛び地 25マス (>= 25, >= 12, span 5x5)

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(2);
    expect(anchors[0]).toMatchObject({ factionId: 1, cellCount: 80, isPrimary: true });
    expect(anchors[1]).toMatchObject({ factionId: 1, cellCount: 25, isPrimary: false });
  });

  it('大規模勢力では比率15%未満の小飛び地を除外しつつ、100マス以上の大飛び地を救済する', () => {
    const sz = 80;
    const board = createLandBoard(sz);
    paintRect(board, sz, 1, 1, 50, 40, 2); // メイン 2000マス（15% = 300）
    paintRect(board, sz, 60, 5, 6, 5, 2); // 30マス（< 300 かつ < 100 -> 除外）
    paintRect(board, sz, 60, 20, 10, 10, 2); // 100マス（>= largeEnclaveCells -> 採用）

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(2);
    expect(anchors[0]).toMatchObject({ factionId: 2, cellCount: 2000, isPrimary: true });
    expect(anchors[1]).toMatchObject({ factionId: 2, cellCount: 100, isPrimary: false });
  });

  it('飛び地が上限を超える場合は面積降順で上位 maxEnclavesPerFaction 件のみ採用される', () => {
    const sz = 80;
    const board = createLandBoard(sz);
    paintRect(board, sz, 1, 1, 20, 10, 3); // メイン 200マス
    // 飛び地を5つ配置（49, 42, 36, 30, 25マス）
    paintRect(board, sz, 30, 1, 7, 7, 3); // 49
    paintRect(board, sz, 40, 1, 7, 6, 3); // 42
    paintRect(board, sz, 50, 1, 6, 6, 3); // 36
    paintRect(board, sz, 60, 1, 6, 5, 3); // 30
    paintRect(board, sz, 70, 1, 5, 5, 3); // 25 -> 5番目なので落選

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1 + DEFAULT_ENCLAVE_LABEL_CONFIG.maxEnclavesPerFaction);
    expect(anchors.map((a) => a.cellCount)).toEqual([200, 49, 42, 36, 30]);
    expect(anchors.map((a) => a.isPrimary)).toEqual([true, false, false, false, false]);
  });

  it('同一サイズのクラスタが2つある場合でも1件のみ isPrimary=true で決定的に並ぶ', () => {
    const sz = 30;
    const board = createLandBoard(sz);
    paintRect(board, sz, 18, 18, 6, 6, 5); // 36マス（右下）
    paintRect(board, sz, 2, 2, 6, 6, 5); // 36マス（左上）

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(2);
    expect(anchors[0]).toMatchObject({ centerX: 5, centerY: 5, isPrimary: true });
    expect(anchors[1]).toMatchObject({ centerX: 21, centerY: 21, isPrimary: false });
  });

  it('scratch バッファを再利用して連続呼び出ししても結果が汚染されない', () => {
    const sz = 30;
    const scratch: ClusterScanScratch = {
      visited: new Uint8Array(sz * sz),
      queue: new Int32Array(sz * sz),
    };

    const board1 = createLandBoard(sz);
    paintRect(board1, sz, 0, 0, 10, 10, 1);
    const res1 = computeFactionLabelAnchors(board1, sz, scratch);
    expect(res1).toHaveLength(1);

    const board2 = createLandBoard(sz);
    paintRect(board2, sz, 2, 2, 8, 8, 2);
    paintRect(board2, sz, 18, 18, 5, 5, 2);
    const res2 = computeFactionLabelAnchors(board2, sz, scratch);
    expect(res2).toHaveLength(2);
    expect(res2.every((a) => a.factionId === 2)).toBe(true);
  });

  it('U字型・ドーナツ型など非凸クラスタでも重心が領土外なら最近傍の自クラスタ内セルへスナップされる', () => {
    const sz = 20;
    const board = createLandBoard(sz);
    // ドーナツ型（外周 7x7、内側の穴 5x5 は海または他勢力）
    paintRect(board, sz, 2, 2, 7, 7, 1);
    paintRect(board, sz, 3, 3, 5, 5, 2); // 内部は勢力2（穴）

    const anchors = computeFactionLabelAnchors(board, sz);
    const fac1 = anchors.find((a) => a.factionId === 1);
    expect(fac1).toBeDefined();
    const cx = Math.floor(fac1!.centerX);
    const cy = Math.floor(fac1!.centerY);
    const off = (cy * sz + cx) * CELL_BYTES;
    expect(board[off] & 1).toBe(1);
    expect(board[off + 4] | (board[off + 5] << 8)).toBe(1);
  });

  it('U字型の内側に同一勢力の別飛び地があっても、U字クラスタのアンカーが別飛び地セルへ誤スナップされない', () => {
    const sz = 25;
    const board = createLandBoard(sz);
    // U字型クラスタ（x=2..12, y=2..12、中央の窪みに余白を残す）
    paintRect(board, sz, 2, 2, 3, 11, 1); // 左腕
    paintRect(board, sz, 10, 2, 3, 11, 1); // 右腕
    paintRect(board, sz, 5, 10, 5, 3, 1); // 底辺
    // U字の窪み中央（算術重心付近）に、U字とは非連結な同じ勢力1の小飛び地を配置（y=5..6, x=6..8 は左右・底辺と2マス以上離す）
    paintRect(board, sz, 6, 4, 3, 3, 1); // 9マス小飛び地（minEnclaveCells=25未満）

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    const primary = anchors[0];
    expect(primary.isPrimary).toBe(true);
    const cx = Math.floor(primary.centerX);
    const cy = Math.floor(primary.centerY);
    // 小飛び地 (x=6..8, y=4..6) には入らず、U字自身のセルにスナップされていること
    const inSmallEnclave = cx >= 6 && cx <= 8 && cy >= 4 && cy <= 6;
    expect(inSmallEnclave).toBe(false);
    const off = (cy * sz + cx) * CELL_BYTES;
    expect(board[off + 4] | (board[off + 5] << 8)).toBe(1);
  });

  it('斜め（8近傍）で接する領土は単一クラスタとして統合される', () => {
    const sz = 20;
    const board = createLandBoard(sz);
    // 左上ブロック (2,2)-(6,6) と右下ブロック (7,7)-(11,11) が (6,6)-(7,7) で斜め接続
    paintRect(board, sz, 2, 2, 5, 5, 4); // 25マス
    paintRect(board, sz, 7, 7, 5, 5, 4); // 25マス

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    expect(anchors[0]).toMatchObject({
      factionId: 4,
      cellCount: 50,
      spanW: 10,
      spanH: 10,
      isPrimary: true,
    });
  });

  it('重心座標の小数部が0.5以上でも描画セル(floor(mean+0.5))が領土外なら自クラスタへスナップする', () => {
    const sz = 16;
    const board = createLandBoard(sz);
    // (6,0) のみ海にし、周囲の {(4,0),(5,0),(7,0),(8,0),(5,1),(6,1)} を勢力1にする
    // meanX = 35/6 ≈ 5.833 (描画 centerX ≈ 6.333), meanY = 2/6 ≈ 0.333 (描画 centerY ≈ 0.833)
    // 描画セルは (6, 0) = 海 だが、floor(meanX)=5, floor(meanY)=0 は自クラスタという境界ケース
    paintRect(board, sz, 6, 0, 1, 1, 0, false);
    paintRect(board, sz, 4, 0, 2, 1, 1);
    paintRect(board, sz, 7, 0, 2, 1, 1);
    paintRect(board, sz, 5, 1, 2, 1, 1);

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    const cx = Math.floor(anchors[0].centerX);
    const cy = Math.floor(anchors[0].centerY);
    expect(cx === 6 && cy === 0).toBe(false);
    const off = (cy * sz + cx) * CELL_BYTES;
    expect(board[off] & 1).toBe(1);
    expect(board[off + 4] | (board[off + 5] << 8)).toBe(1);
  });

  it('描画セル(floor(mean+0.5))が自クラスタ内なら floor(mean) が領土外でも不要なスナップを行わない', () => {
    const sz = 16;
    const board = createLandBoard(sz);
    // (5,0) のみ海にし、{(3,0),(4,0),(6,0),(7,0),(8,0),(5,1),(6,1)} を勢力1の単一8近傍クラスタにする
    // meanX = 39/7 ≈ 5.571, meanY = 2/7 ≈ 0.286
    // floor(meanX)=5, floor(meanY)=0 は海だが、描画セル floor(meanX+0.5)=6, floor(meanY+0.5)=0 は自領土のため
    // 不要なスナップが起きず算術重心 (meanX+0.5, meanY+0.5) が維持される
    paintRect(board, sz, 5, 0, 1, 1, 0, false);
    paintRect(board, sz, 3, 0, 2, 1, 1);
    paintRect(board, sz, 6, 0, 3, 1, 1);
    paintRect(board, sz, 5, 1, 2, 1, 1);

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(1);
    expect(anchors[0].centerX).toBeCloseTo(39 / 7 + 0.5, 5);
    expect(anchors[0].centerY).toBeCloseTo(2 / 7 + 0.5, 5);
  });

  it('大勢力の飛び地よりも小勢力のメイン領土が優先して先頭に並ぶ', () => {
    const sz = 60;
    const board = createLandBoard(sz);
    // 勢力1: メイン400マス + 飛び地100マス
    paintRect(board, sz, 0, 0, 20, 20, 1);
    paintRect(board, sz, 30, 0, 10, 10, 1);
    // 勢力2: メイン25マス（飛び地100マスより面積は小さいがメイン領土）
    paintRect(board, sz, 30, 20, 5, 5, 2);

    const anchors = computeFactionLabelAnchors(board, sz);
    expect(anchors).toHaveLength(3);
    expect(anchors[0]).toMatchObject({ factionId: 1, isPrimary: true, cellCount: 400 });
    expect(anchors[1]).toMatchObject({ factionId: 2, isPrimary: true, cellCount: 25 });
    expect(anchors[2]).toMatchObject({ factionId: 1, isPrimary: false, cellCount: 100 });
  });
});

describe('computeFactionLabelDrawMetrics', () => {
  const makeAnchor = (overrides: Partial<FactionClusterAnchor>): FactionClusterAnchor => ({
    factionId: 1,
    centerX: 10,
    centerY: 10,
    cellCount: 25,
    spanW: 5,
    spanH: 5,
    isPrimary: true,
    ...overrides,
  });

  it('メイン領土は小規模クラスタ・低ズームでも表示候補となり cellCount=0 のみ非表示になる', () => {
    const smallPrimary = makeAnchor({ isPrimary: true, spanW: 1, spanH: 1, cellCount: 1 });
    const m = computeFactionLabelDrawMetrics(smallPrimary, 2.0);
    expect(m.visible).toBe(true);
    expect(m.fontSize).toBe(MIN_FACTION_LABEL_FONT_SIZE);

    const empty = makeAnchor({ isPrimary: true, spanW: 0, spanH: 0, cellCount: 0 });
    expect(computeFactionLabelDrawMetrics(empty, 5.0).visible).toBe(false);
  });

  it('飛び地は拡大して clusterPx >= 24 かつ areaPx >= 14 になったとき表示される', () => {
    const enclave = makeAnchor({ isPrimary: false, spanW: 5, spanH: 5, cellCount: 25 });
    // zoom=3.6 -> clusterPx=18, areaPx=18 -> 非表示
    expect(computeFactionLabelDrawMetrics(enclave, 3.6).visible).toBe(false);
    // zoom=4.8 -> clusterPx=24, areaPx=24 -> 表示
    expect(computeFactionLabelDrawMetrics(enclave, 4.8).visible).toBe(true);
  });

  it('100マス（10x10）の大飛び地は全体俯瞰ズーム(zoom=3.6)でも表示される', () => {
    const bigEnclave = makeAnchor({ isPrimary: false, spanW: 10, spanH: 10, cellCount: 100 });
    // zoom=3.6 -> clusterPx=36 >= 24, areaPx=36 >= 14
    const m = computeFactionLabelDrawMetrics(bigEnclave, 3.6);
    expect(m.visible).toBe(true);
    expect(m.fontSize).toBeGreaterThanOrEqual(MIN_FACTION_LABEL_FONT_SIZE);
  });
});

describe('shouldSkipOverlappingSameFactionLabel', () => {
  it('パディング込みで近接・交差する既描画ラベルがあれば true を返す', () => {
    const placed = [{ left: 100, right: 180, top: 100, bottom: 120 }];
    // 水平距離 10px（デフォルト padX=16 未満）
    expect(
      shouldSkipOverlappingSameFactionLabel(
        { left: 190, right: 250, top: 100, bottom: 120 },
        placed
      )
    ).toBe(true);
  });

  it('余白以上に十分離れていれば false を返す', () => {
    const placed = [{ left: 100, right: 180, top: 100, bottom: 120 }];
    // 水平距離 30px（>= padX=16）
    expect(
      shouldSkipOverlappingSameFactionLabel(
        { left: 210, right: 270, top: 100, bottom: 120 },
        placed
      )
    ).toBe(false);
  });
});

describe('fitFactionLabelFontSize', () => {
  const makeAnchor = (overrides: Partial<FactionClusterAnchor>): FactionClusterAnchor => ({
    factionId: 1,
    centerX: 10,
    centerY: 10,
    cellCount: 100,
    spanW: 10,
    spanH: 10,
    isPrimary: true,
    ...overrides,
  });

  it('領土幅に対して短い名前は基本フォントサイズを維持する', () => {
    const anchor = makeAnchor({ spanW: 20, spanH: 20, cellCount: 400, isPrimary: true });
    // zoom=5 -> territoryW=100, maxAllowedWidth=135, measuredWidth=80 <= 135
    expect(fitFactionLabelFontSize(22, 80, anchor, 5)).toBe(22);
  });

  it('長い勢力名が領土幅を大きく超える場合は領土幅内に収まるよう縮小する', () => {
    const anchor = makeAnchor({ spanW: 10, spanH: 10, cellCount: 100, isPrimary: true });
    // zoom=6 -> territoryW=60, maxAllowedWidth=58.8, measuredWidth=240
    // 22 * (58.8 / 240) = 5.39 -> 最小9pxへクランプ
    expect(fitFactionLabelFontSize(22, 240, anchor, 6)).toBe(MIN_FACTION_LABEL_FONT_SIZE);

    // zoom=10 -> territoryW=100, maxAllowedWidth=98, measuredWidth=200
    // floor(32 * (98 / 200)) = 15
    expect(fitFactionLabelFontSize(32, 200, anchor, 10)).toBe(15);
  });

  it('縦長領土やスカスカな非凸領土でも横幅を大きく超えて隣国を覆わない', () => {
    // 縦長領土: spanW=8, spanH=40, cellCount=320, zoom=5 -> territoryW=40, maxAllowedWidth=56
    const tall = makeAnchor({ spanW: 8, spanH: 40, cellCount: 320, isPrimary: true });
    expect(fitFactionLabelFontSize(20, 112, tall, 5)).toBe(10);

    // 非凸スカスカ領土: spanW=30, spanH=30, cellCount=150, zoom=5 -> effectiveSpanW ≈ 18.37, maxAllowedWidth ≈ 90.0
    const sparse = makeAnchor({ spanW: 30, spanH: 30, cellCount: 150, isPrimary: true });
    expect(fitFactionLabelFontSize(20, 180, sparse, 5)).toBe(10);
  });
});

describe('computeFactionLabelAlpha', () => {
  it('通常ズームでは1.0、高ズームでは編集視界のため減衰し下限0.42を下回らない', () => {
    expect(computeFactionLabelAlpha(10, 0)).toBe(1);
    expect(computeFactionLabelAlpha(16, 0)).toBe(1);
    expect(computeFactionLabelAlpha(24, 0)).toBeCloseTo(0.71, 2);
    expect(computeFactionLabelAlpha(48, 0)).toBe(0.42);
  });

  it('重ね塗り層数表示モードかつ数字表示ズーム域では不透明度を0.35以下に抑える', () => {
    expect(computeFactionLabelAlpha(14, 2)).toBe(1);
    expect(computeFactionLabelAlpha(15, 2)).toBe(0.35);
    expect(computeFactionLabelAlpha(32, 2)).toBe(0.35);
  });
});

describe('shouldSkipOverlappingLabel と isLabelRectOutsideViewport', () => {
  it('他勢力ラベル同士の重複判定では余白3px・2px境界で判定する', () => {
    const placed = [{ left: 100, right: 180, top: 100, bottom: 120 }];
    // 水平距離2px (< 3) -> 重複扱い
    expect(
      shouldSkipOverlappingLabel({ left: 182, right: 240, top: 100, bottom: 120 }, placed)
    ).toBe(true);
    // 水平距離3px (>= 3) -> 非重複
    expect(
      shouldSkipOverlappingLabel({ left: 183, right: 240, top: 100, bottom: 120 }, placed)
    ).toBe(false);
  });

  it('中心が画面外でもラベル矩形の一部が画面内にかかっていればカリングしない', () => {
    // 中心 x=-220 だが右端 x=20 で画面内にかかっている長大ラベル
    const partialVisible = { left: -460, right: 20, top: 100, bottom: 130 };
    expect(isLabelRectOutsideViewport(partialVisible, 1280, 720)).toBe(false);

    // 縁取り余白(6px)も含めて完全に画面左外
    const fullyOutside = { left: -460, right: -10, top: 100, bottom: 130 };
    expect(isLabelRectOutsideViewport(fullyOutside, 1280, 720)).toBe(true);
  });

  it('縁取り幅を含めたラベル矩形では大フォント時の縁取り接触が重複判定で回避される', () => {
    const strokeW = computeFactionLabelStrokeWidth(44);
    expect(strokeW).toBeCloseTo(9.68, 2);
    // fontSize=44 の2ラベル（高さ44, strokePad≈4.84）。中心間Y距離が54pxのとき
    // 本体のみなら隙間10px > padY(2) で非重複だが、縁取り込みでは上端/下端が接触範囲に入り重複判定になる
    const rectA = buildFactionLabelScreenRect(200, 100, 100, 44);
    const rectB = buildFactionLabelScreenRect(200, 154, 100, 44);
    expect(shouldSkipOverlappingLabel(rectB, [rectA])).toBe(true);
  });
});

describe('resolveFactionLabelPlacement', () => {
  const makeAnchor = (overrides: Partial<FactionClusterAnchor>): FactionClusterAnchor => ({
    factionId: 1,
    centerX: 10,
    centerY: 10,
    cellCount: 100,
    spanW: 10,
    spanH: 10,
    isPrimary: true,
    ...overrides,
  });

  it('重なりがなければ中心座標のままフィット済みサイズで配置される', () => {
    const anchor = makeAnchor({ spanW: 20, spanH: 20, cellCount: 400 });
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 400,
      screenY: 300,
      baseFontSize: 22,
      zoom: 5,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [],
      measureWidth: (fs) => fs * 4,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(400);
    expect(placed!.screenY).toBe(300);
    expect(placed!.fontSize).toBe(22);
  });

  it('上下に十分な自領土余白がある場合は、中心縮小より先に上下オフセットで元サイズを維持する', () => {
    const anchor = makeAnchor({ spanW: 30, spanH: 30, cellCount: 900 });
    // 左右に間隔50pxの空きを残してラベルを配置（center=200 -> 175..225）し、上下は空いている
    const blockers = [
      { left: 80, right: 175, top: 280, bottom: 320 },
      { left: 225, right: 320, top: 280, bottom: 320 },
    ];
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 200,
      screenY: 300,
      baseFontSize: 24,
      zoom: 5,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: blockers,
      measureWidth: (fs) => fs * 4,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(200);
    expect(placed!.screenY).not.toBe(300);
    expect(placed!.fontSize).toBe(24);
    expect(shouldSkipOverlappingLabel(placed!.rect, blockers)).toBe(false);
  });

  it('最小フォントへ縮小しても中心が踏まれているメイン領土は上下オフセットで表示される', () => {
    const anchor = makeAnchor({ factionId: 2, spanW: 8, spanH: 8, cellCount: 64 });
    const blocker = { left: 160, right: 240, top: 290, bottom: 310 };
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 200,
      screenY: 300,
      baseFontSize: 12,
      zoom: 3,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [blocker],
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(200);
    expect(placed!.screenY).toBeLessThan(300);
    expect(shouldSkipOverlappingLabel(placed!.rect, [blocker])).toBe(false);
  });

  it('横に隣接する大勢力と中小勢力が低ズーム（zoom=3.0）でも両方配置される', () => {
    // 勢力1（大）: 中心x=100(px=300), spanW=40 -> 右端360
    const large = makeAnchor({ factionId: 1, spanW: 40, spanH: 40, cellCount: 1600 });
    // 勢力2（中小）: 中心x=125(px=375), spanW=10 -> 勢力1のすぐ右隣
    const small = makeAnchor({ factionId: 2, spanW: 10, spanH: 10, cellCount: 100 });
    const zoom = 3.0;
    const allPlaced: ReturnType<typeof buildFactionLabelScreenRect>[] = [];

    const mLarge = computeFactionLabelDrawMetrics(large, zoom);
    const pLarge = resolveFactionLabelPlacement({
      anchor: large,
      screenX: 300,
      screenY: 300,
      baseFontSize: mLarge.fontSize,
      zoom,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: allPlaced,
      measureWidth: (fs) => fs * 6, // 6文字相当の勢力名
    });
    expect(pLarge).not.toBeNull();
    allPlaced.push(pLarge!.rect);

    const mSmall = computeFactionLabelDrawMetrics(small, zoom);
    const pSmall = resolveFactionLabelPlacement({
      anchor: small,
      screenX: 375,
      screenY: 300,
      baseFontSize: mSmall.fontSize,
      zoom,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: allPlaced,
      measureWidth: (fs) => fs * 6,
    });
    expect(pSmall).not.toBeNull();
    expect(shouldSkipOverlappingLabel(pSmall!.rect, allPlaced)).toBe(false);
  });

  it('上側オフセットが画面外に出る場合は下側オフセットへフォールバックする', () => {
    const anchor = makeAnchor({ factionId: 3, spanW: 8, spanH: 8, cellCount: 64 });
    // 画面上端付近 y=4 に中心があり、中心自体は他のラベルでブロックされている
    const blocker = { left: 160, right: 240, top: 0, bottom: 12 };
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 200,
      screenY: 4,
      baseFontSize: 12,
      zoom: 3,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [blocker],
      measureWidth: (fs) => fs * 4,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenY).toBeGreaterThan(4);
    expect(isLabelRectOutsideViewport(placed!.rect, 1280, 720, 1)).toBe(false);
  });

  it('飛び地は中心位置で衝突した場合にオフセット配置せず null を返す', () => {
    const enclave = makeAnchor({
      factionId: 4,
      spanW: 10,
      spanH: 10,
      cellCount: 100,
      isPrimary: false,
    });
    const blocker = { left: 160, right: 240, top: 290, bottom: 310 };
    const placed = resolveFactionLabelPlacement({
      anchor: enclave,
      screenX: 200,
      screenY: 300,
      baseFontSize: 14,
      zoom: 4,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [blocker],
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).toBeNull();
  });

  it('7〜8px の小フォント時は文字潰れと判定矩形膨張を抑えた細い縁取り線幅になる', () => {
    expect(computeFactionLabelStrokeWidth(9)).toBe(2.5);
    expect(computeFactionLabelStrokeWidth(8)).toBeCloseTo(2.08, 2);
    expect(computeFactionLabelStrokeWidth(7)).toBeCloseTo(1.82, 2);
    expect(computeFactionLabelStrokeWidth(7)).toBeGreaterThanOrEqual(1.8);
    expect(computeFactionLabelStrokeWidth(8)).toBeLessThan(2.5);
  });

  it('上下が他ラベルで塞がれ中心の左右隙間が9pxでは入らず7〜8pxなら入る場合はコンパクトサイズへ縮小する', () => {
    const anchor = makeAnchor({ factionId: 10, spanW: 20, spanH: 20, cellCount: 400 });
    // 中心200に対して左右36pxの空き (182..218) かつ上下も自領土内では塞がれている状態。measureWidth(fs) = fs * 4 のとき:
    // fs=9 -> width=36, strokePad=1.25 -> 左右に合計38.5px必要（padX=3 込みで44.5px必要 -> NG）
    // fs=7 -> width=28, strokePad=0.91 -> 29.82px（padX=3 込みで35.82px -> 36px内に収まる）
    const blockers = [
      { left: 80, right: 182, top: 280, bottom: 320 },
      { left: 218, right: 320, top: 280, bottom: 320 },
      { left: 80, right: 320, top: 200, bottom: 280 },
      { left: 80, right: 320, top: 320, bottom: 400 },
    ];
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 200,
      screenY: 300,
      baseFontSize: 18,
      zoom: 5,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: blockers,
      measureWidth: (fs) => fs * 4,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(200);
    expect(placed!.screenY).toBe(300);
    expect(placed!.fontSize).toBe(MIN_COMPACT_FACTION_LABEL_FONT_SIZE);
    expect(shouldSkipOverlappingLabel(placed!.rect, blockers)).toBe(false);
  });

  it('大勢力(44px)ラベルの中心付近に重なる小勢力(9px)が大勢力ラベルを跨いで重なりなく配置される', () => {
    const largeRect = buildFactionLabelScreenRect(400, 300, 200, 44);
    const smallAnchor = makeAnchor({ factionId: 11, spanW: 6, spanH: 6, cellCount: 36 });
    const placed = resolveFactionLabelPlacement({
      anchor: smallAnchor,
      screenX: 400,
      screenY: 300,
      baseFontSize: MIN_FACTION_LABEL_FONT_SIZE,
      zoom: 2.8,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [largeRect],
      measureWidth: (fs) => fs * 6,
    });
    expect(placed).not.toBeNull();
    expect(shouldSkipOverlappingLabel(placed!.rect, [largeRect])).toBe(false);
  });

  it('上下が他勢力ラベルで塞がれている場合は左右オフセットで配置される', () => {
    const anchor = makeAnchor({ factionId: 12, spanW: 10, spanH: 10, cellCount: 100 });
    // 上下方向 (±55px 以上) をすべて覆う縦帯ブロッカー（横幅は狭い）
    const verticalBlocker = { left: 285, right: 315, top: 230, bottom: 370 };
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 300,
      screenY: 300,
      baseFontSize: 10,
      zoom: 3,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [verticalBlocker],
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).not.toBe(300);
    expect(shouldSkipOverlappingLabel(placed!.rect, [verticalBlocker])).toBe(false);
  });

  it('狭い密集エリアに16文字の勢力名を持つ8勢力が全体表示相当で密集しても全員重なりゼロで配置される', () => {
    const zoom = 2.5;
    // 120x80px 程度の狭い範囲内に8勢力の中心が密集している想定
    const anchors: Array<{ anchor: FactionClusterAnchor; sx: number; sy: number }> = [
      { anchor: makeAnchor({ factionId: 1, spanW: 12, spanH: 10, cellCount: 120 }), sx: 400, sy: 300 },
      { anchor: makeAnchor({ factionId: 2, spanW: 10, spanH: 10, cellCount: 100 }), sx: 430, sy: 305 },
      { anchor: makeAnchor({ factionId: 3, spanW: 10, spanH: 8, cellCount: 80 }), sx: 370, sy: 310 },
      { anchor: makeAnchor({ factionId: 4, spanW: 9, spanH: 8, cellCount: 72 }), sx: 405, sy: 325 },
      { anchor: makeAnchor({ factionId: 5, spanW: 8, spanH: 8, cellCount: 64 }), sx: 395, sy: 280 },
      { anchor: makeAnchor({ factionId: 6, spanW: 8, spanH: 7, cellCount: 56 }), sx: 445, sy: 285 },
      { anchor: makeAnchor({ factionId: 7, spanW: 7, spanH: 7, cellCount: 49 }), sx: 355, sy: 285 },
      { anchor: makeAnchor({ factionId: 8, spanW: 6, spanH: 6, cellCount: 36 }), sx: 410, sy: 345 },
    ];
    // 16文字相当の勢力名幅（日本語16文字 ≒ fs * 16）
    const measure16Chars = (fs: number) => fs * 16;
    const allPlaced: ReturnType<typeof buildFactionLabelScreenRect>[] = [];
    const results: Array<ReturnType<typeof resolveFactionLabelPlacement>> = [];

    for (const item of anchors) {
      const m = computeFactionLabelDrawMetrics(item.anchor, zoom);
      const placed = resolveFactionLabelPlacement({
        anchor: item.anchor,
        screenX: item.sx,
        screenY: item.sy,
        baseFontSize: m.fontSize,
        zoom,
        cssW: 1280,
        cssH: 720,
        allPlacedRects: allPlaced,
        measureWidth: measure16Chars,
      });
      results.push(placed);
      if (placed) {
        expect(shouldSkipOverlappingLabel(placed.rect, allPlaced)).toBe(false);
        allPlaced.push(placed.rect);
      }
    }

    expect(results.every((r) => r !== null)).toBe(true);
    expect(allPlaced).toHaveLength(8);
  });

  it('隣の大勢力ラベルの端と水平干渉しても上下に自領土余白があれば縮小せず上下オフセットで元サイズを維持する', () => {
    // 添付画像「なさけキングダム」相当: 隣の大勢力ラベルが中心右/左に食い込み、本領土は上下に広い
    const anchor = makeAnchor({ factionId: 13, spanW: 24, spanH: 28, cellCount: 550 });
    const neighborLargeRect = buildFactionLabelScreenRect(260, 300, 180, 28);
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 400,
      screenY: 300,
      baseFontSize: 18,
      zoom: 4,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [neighborLargeRect],
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(400);
    expect(placed!.screenY).not.toBe(300);
    expect(placed!.fontSize).toBe(18);
    expect(shouldSkipOverlappingLabel(placed!.rect, [neighborLargeRect])).toBe(false);
  });

  it('上側が別ラベルで塞がれ下側が空いている場合は下側へずらして通常サイズを維持する', () => {
    const anchor = makeAnchor({ factionId: 14, spanW: 24, spanH: 28, cellCount: 600 });
    const blockers = [
      buildFactionLabelScreenRect(310, 300, 160, 20), // 左隣から中心にかかる
      buildFactionLabelScreenRect(400, 265, 140, 20), // 上側も塞いでいる
    ];
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 400,
      screenY: 300,
      baseFontSize: 16,
      zoom: 4,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: blockers,
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(400);
    expect(placed!.screenY).toBeGreaterThan(300);
    expect(placed!.fontSize).toBe(16);
    expect(shouldSkipOverlappingLabel(placed!.rect, blockers)).toBe(false);
  });

  it('大領土で44px大フォントラベルを跨ぐため48px超の移動が必要な場合でも自領土内（最大96px）で通常サイズを維持する', () => {
    const anchor = makeAnchor({ factionId: 15, spanW: 40, spanH: 40, cellCount: 1600 });
    // center=300 を覆う 44px ラベルと 36px の自身ラベルのため上下いずれの回避にも |dy|>48 が必要
    const hugeBlocker = buildFactionLabelScreenRect(400, 300, 240, 44);
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 400,
      screenY: 300,
      baseFontSize: 36,
      zoom: 6,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: [hugeBlocker],
      measureWidth: (fs) => fs * 6,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(400);
    expect(Math.abs(placed!.screenY - 300)).toBeGreaterThan(48);
    expect(Math.abs(placed!.screenY - 300)).toBeLessThanOrEqual(96);
    expect(placed!.fontSize).toBe(36);
    expect(shouldSkipOverlappingLabel(placed!.rect, [hugeBlocker])).toBe(false);
  });

  it('通常サイズでは上下に入らないが中間サイズなら上下に入る場合は7px縮小より中間サイズの上下配置が選ばれる', () => {
    const anchor = makeAnchor({ factionId: 16, spanW: 24, spanH: 24, cellCount: 576 });
    // 左右の幅100pxの縦壁 (250..350 が空き) の中央に中心ブロッカーを置く
    // fitted=20 (width=100) は壁に干渉するため上下に入らないが、0.78x=15 (width=75) なら壁内で上下配置できる
    const blockers = [
      { left: 100, right: 250, top: 220, bottom: 380 },
      { left: 350, right: 500, top: 220, bottom: 380 },
      { left: 260, right: 340, top: 292, bottom: 308 },
    ];
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 300,
      screenY: 300,
      baseFontSize: 20,
      zoom: 5,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: blockers,
      measureWidth: (fs) => fs * 5,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(300);
    expect(placed!.screenY).not.toBe(300);
    expect(placed!.fontSize).toBe(15);
    expect(shouldSkipOverlappingLabel(placed!.rect, blockers)).toBe(false);
  });

  it('極小領土で自領土内の上下余白が不足し中心に9pxなら収まる場合は領土外へ大きく飛び出さず中心縮小する', () => {
    // territoryH = 5 * 3 = 15px -> verticalPreferMaxOffsetY = 7px（高さ24pxブロッカーを跨げない）
    const anchor = makeAnchor({ factionId: 17, spanW: 16, spanH: 5, cellCount: 80 });
    const blockers = [
      { left: 100, right: 177, top: 288, bottom: 312 },
      { left: 223, right: 300, top: 288, bottom: 312 },
    ];
    const placed = resolveFactionLabelPlacement({
      anchor,
      screenX: 200,
      screenY: 300,
      baseFontSize: 14,
      zoom: 3,
      cssW: 1280,
      cssH: 720,
      allPlacedRects: blockers,
      measureWidth: (fs) => fs * 4,
    });
    expect(placed).not.toBeNull();
    expect(placed!.screenX).toBe(200);
    expect(placed!.screenY).toBe(300);
    expect(placed!.fontSize).toBe(MIN_FACTION_LABEL_FONT_SIZE);
    expect(shouldSkipOverlappingLabel(placed!.rect, blockers)).toBe(false);
  });
});

it('俯瞰でも自勢力を旗付きで優先し、小国の勢力名も省略せず表示する', () => {
  const layout = (zoom: number) => placeFactionLabels({
    ctx: { measureText: (s: string) => ({ width: s.length * 11 }) } as CanvasRenderingContext2D,
    cam: { cx: 0, cy: 0, zoom }, cssW: 600, cssH: 400, overlayMode: 0,
    anchors: [1, 2].map(factionId => ({ factionId, centerX: 0, centerY: 0, spanW: 3, spanH: 3, cellCount: 9, isPrimary: true })),
    priorityFactionIds: { myFactionId: 2 }, labelWidthCache: new Map(), resolveFactionName: () => 'みどりの共和国',
  });
  expect(layout(1).map(l => l.name)).toEqual(['⚑ みどりの共和国', 'みどりの共和国']);
  expect(layout(1).every(l => l.fontSize >= 11)).toBe(true);
  expect(layout(3)[1].name).toBe('みどりの共和国');
});

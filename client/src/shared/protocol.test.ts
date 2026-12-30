import { describe, expect, it } from 'vitest';
import {
  CELL_BYTES,
  computeCellTickIncome,
  computeDevelopApCost,
  computeEffectiveApBounds,
  encodeClientAction,
  encodeClientBatchAction,
  encodeClientBatchEnd,
  getJoinPolicyLabel,
  JOIN_POLICY_APPROVAL,
  JOIN_POLICY_CLOSED,
  JOIN_POLICY_OPEN,
  normalizeAutoPaintTargets,
  OP_CLIENT_ACTION,
  OP_CLIENT_BATCH_ACTION,
  OP_CLIENT_BATCH_END,
  packAllCellsToRgba8ui,
  packCellToRgba8ui,
  phaseFromCode,
  PALETTE_CATEGORIES,
  PALETTE_HEX,
  PALETTE_RGBA_U8,
  PALETTE_SIZE,
  pickDistinctColorId,
  readCellAssimilationTicks,
  readCellOldCoreTtl,
} from './protocol';

function writeRawCell(
  raw: Uint8Array,
  idx: number,
  opts: {
    terrain: number;
    colorId: number;
    layers: number;
    isCore?: boolean;
    assimilation?: number;
    oldCoreTtl?: number;
    factionId?: number;
    oldCoreFaction?: number;
  }
) {
  const off = idx * CELL_BYTES;
  const assim = (opts.assimilation ?? 0) & 0x7f;
  const oldTtl = (opts.oldCoreTtl ?? 0) & 0x7f;
  const fid = opts.factionId ?? 0;
  const ocf = opts.oldCoreFaction ?? 0;
  raw[off] = (opts.terrain & 1) | (((assim >> 3) & 0x0f) << 1) | (((oldTtl >> 4) & 0x07) << 5);
  raw[off + 1] = opts.colorId & 0xff;
  raw[off + 2] = opts.layers & 0xff;
  raw[off + 3] = (opts.isCore ? 1 : 0) | ((assim & 0x07) << 1) | ((oldTtl & 0x0f) << 4);
  raw[off + 4] = fid & 0xff;
  raw[off + 5] = (fid >> 8) & 0xff;
  raw[off + 6] = ocf & 0xff;
  raw[off + 7] = (ocf >> 8) & 0xff;
}

describe('protocol binary helpers and converters', () => {
  it('packCellToRgba8ui (方式3A) packs colorId(8bit)/layers/state4/factionId and sea sentinel', () => {
    const raw = new Uint8Array(CELL_BYTES * 8);
    const gpu = new Uint8Array(4 * 8);

    // 海マス: R=0, G=0, BA=0xFFFF
    writeRawCell(raw, 0, { terrain: 0, colorId: 9, layers: 3, factionId: 5 });
    packCellToRgba8ui(raw, 0, gpu, 10);
    expect(Array.from(gpu.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);

    // 通常陸地 + colorId=200(8bit)
    writeRawCell(raw, 1, { terrain: 1, colorId: 200, layers: 12, factionId: 0x1234 });
    packCellToRgba8ui(raw, 1, gpu, 10, 15);
    expect(Array.from(gpu.slice(4, 8))).toEqual([200, 12 | (0 << 4), 0x34, 0x12]);

    // 同化進行 (req=10 のとき 9 -> round(9*6/10)=5)
    writeRawCell(raw, 2, { terrain: 1, colorId: 45, layers: 1, assimilation: 9, factionId: 7 });
    packCellToRgba8ui(raw, 2, gpu, 10);
    expect(gpu[9] >> 4).toBe(5);
    // req<=6 で assimilation>6 のときは上限 6 へクランプされ state4=7 (旧中核) へ溢れないこと
    packCellToRgba8ui(raw, 2, gpu, 5);
    expect(gpu[9] >> 4).toBe(6);
    // req<=6 ではそのまま (assimilation=2 -> 2)
    writeRawCell(raw, 2, { terrain: 1, colorId: 45, layers: 1, assimilation: 2, factionId: 7 });
    packCellToRgba8ui(raw, 2, gpu, 5);
    expect(gpu[9] >> 4).toBe(2);

    // 旧中核のみ -> 7、旧中核 + 同化 (req=100, 50 -> 3) -> 10
    writeRawCell(raw, 3, { terrain: 1, colorId: 1, layers: 1, oldCoreTtl: 16, factionId: 7 });
    packCellToRgba8ui(raw, 3, gpu, 10);
    expect(gpu[13] >> 4).toBe(7);
    writeRawCell(raw, 3, { terrain: 1, colorId: 1, layers: 1, oldCoreTtl: 100, assimilation: 50, factionId: 7 });
    packCellToRgba8ui(raw, 3, gpu, 100);
    expect(gpu[13] >> 4).toBe(7 + 3);

    // 中核 -> 14、中核 + 旧中核(異常状態フォールバック) -> 15
    writeRawCell(raw, 4, { terrain: 1, colorId: 63, layers: 10, isCore: true, factionId: 300 });
    packCellToRgba8ui(raw, 4, gpu, 10, 10);
    expect(Array.from(gpu.slice(16, 20))).toEqual([63, 10 | (14 << 4), 300 & 0xff, 300 >> 8]);
    writeRawCell(raw, 5, { terrain: 1, colorId: 255, layers: 1, isCore: true, oldCoreTtl: 3, factionId: 2 });
    packCellToRgba8ui(raw, 5, gpu, 10);
    expect(gpu[20]).toBe(255);
    expect(gpu[21] >> 4).toBe(15);

    // 破損 factionId=0xFFFF の陸地は海センチネルと衝突しないよう無所属へ丸める
    writeRawCell(raw, 6, { terrain: 1, colorId: 4, layers: 1, factionId: 0xffff });
    packCellToRgba8ui(raw, 6, gpu, 10);
    expect(gpu[26]).toBe(0);
    expect(gpu[27]).toBe(0);

    // maxLayers > 15 (例: 30) のときは 1層を 1、2層以上を 2..15 へ線形量子化し、maxLayers <= 15 では無劣化維持
    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 1, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 30);
    expect(gpu[29] & 0x0f).toBe(1);

    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 2, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 30);
    expect(gpu[29] & 0x0f).toBe(2);

    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 15, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 30);
    expect(gpu[29] & 0x0f).toBe(8);

    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 30, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 30);
    expect(gpu[29] & 0x0f).toBe(15);

    // 上限超過値も 4bit 上限 15 にクランプされ state4 を破壊しないこと
    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 40, isCore: true, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 30);
    expect(gpu[29]).toBe(15 | (14 << 4));

    // maxLayers = 15 のときは 15 層が無劣化でそのまま 15 に格納されること
    writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: 15, factionId: 3 });
    packCellToRgba8ui(raw, 7, gpu, 10, 15);
    expect(gpu[29] & 0x0f).toBe(15);

    // 境界値: maxLayers = 1, 2, 15, 16, 100 で 1層と2層以上が正しく量子化されること
    for (const [cap, rawLayer, expected] of [
      [1, 1, 1],
      [2, 1, 1],
      [2, 2, 2],
      [15, 1, 1],
      [15, 2, 2],
      [16, 1, 1],
      [16, 2, 2],
      [16, 16, 15],
      [100, 1, 1],
      [100, 2, 2],
      [100, 100, 15],
    ] as const) {
      writeRawCell(raw, 7, { terrain: 1, colorId: 12, layers: rawLayer, factionId: 3 });
      packCellToRgba8ui(raw, 7, gpu, 10, cap);
      expect(gpu[29] & 0x0f, `cap=${cap}, raw=${rawLayer}`).toBe(expected);
    }
  });

  it('7bit の同化カウントと旧中核 TTL (16や100を含む) を独立に読み取る', () => {
    const raw = new Uint8Array(CELL_BYTES);
    for (const a of [0, 15, 16, 50, 99, 100, 127]) {
      for (const t of [0, 1, 15, 16, 64, 100, 127]) {
        writeRawCell(raw, 0, { terrain: 1, colorId: 3, layers: 2, assimilation: a, oldCoreTtl: t });
        expect(readCellAssimilationTicks(raw, 0)).toBe(a);
        expect(readCellOldCoreTtl(raw, 0)).toBe(t);
      }
    }
  });

  it('packAllCellsToRgba8ui packs an entire boardSize^2 grid', () => {
    const size = 2;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    const gpu = new Uint8Array(size * size * 4);
    writeRawCell(raw, 0, { terrain: 0, colorId: 0, layers: 0 });
    writeRawCell(raw, 3, { terrain: 1, colorId: 255, layers: 10, isCore: true, factionId: 300 });

    // 標準の100層では10層を 2 + round((10 - 2) * 13 / (100 - 2)) = 3 に量子化する
    packAllCellsToRgba8ui(raw, gpu, size, 10);
    expect(gpu[13]).toBe(3 | (14 << 4));

    packAllCellsToRgba8ui(raw, gpu, size, 10, 10);
    expect(Array.from(gpu.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);
    expect(gpu[12]).toBe(255);
    expect(gpu[13]).toBe(10 | (14 << 4));
    expect(gpu[14]).toBe(300 & 0xff);
    expect(gpu[15]).toBe((300 >> 8) & 0xff);

    // 長方形盤面 (4×2)
    const rectRaw = new Uint8Array(4 * 2 * CELL_BYTES);
    const rectGpu = new Uint8Array(4 * 2 * 4);
    writeRawCell(rectRaw, 7, { terrain: 1, colorId: 42, layers: 3, factionId: 12 });
    packAllCellsToRgba8ui(rectRaw, rectGpu, 4, 10, 10, 2);
    expect(Array.from(rectGpu.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);
    expect(Array.from(rectGpu.slice(7 * 4, 8 * 4))).toEqual([42, 3, 12, 0]);
  });

  it('256色パレットは重複がなく、カテゴリが全色を網羅し、サーバーと同期する', () => {
    expect(PALETTE_HEX.length).toBe(PALETTE_SIZE);
    expect(PALETTE_SIZE).toBe(256);
    expect(new Set(PALETTE_HEX).size).toBe(256);
    expect(PALETTE_HEX[0]).toBe('#E63946');
    expect(PALETTE_HEX[63]).toBe('#09090B');
    expect(PALETTE_RGBA_U8.length).toBe(256 * 4);

    expect(PALETTE_CATEGORIES.some((c) => c.key === 'basic')).toBe(false);
    const all = PALETTE_CATEGORIES.find((c) => c.key === 'all')!;
    expect(all.colorIds.length).toBe(256);
    const hueIds = PALETTE_CATEGORIES.filter((c) => c.key !== 'all').flatMap((c) => [
      ...c.colorIds,
    ]);
    expect(hueIds.length).toBe(256);
    expect(new Set(hueIds).size).toBe(256);

    // サーバー palette.rs との完全一致は server 側テスト palette_matches_client_protocol_hex で検証する
  });

  it('pickDistinctColorId は 64 以降の色も選択対象にする', () => {
    const used = new Set<number>(Array.from({ length: 64 }, (_, i) => i));
    expect(pickDistinctColorId(used)).toBeGreaterThanOrEqual(64);
  });

  it('encodeClientAction serializes a 14-byte little-endian frame with war max cost and color mask', () => {
    const buf = encodeClientAction(513, 1020, 2, 0xff, true, 513, 77, 15);
    expect(buf.byteLength).toBe(14);
    const view = new DataView(buf);
    expect(view.getUint8(0)).toBe(OP_CLIENT_ACTION);
    expect(view.getUint16(1, true)).toBe(513);
    expect(view.getUint16(3, true)).toBe(1020);
    expect(view.getUint8(5)).toBe(2);
    expect(view.getUint8(6)).toBe(0xff);
    expect(view.getUint8(7)).toBe(1);
    expect(view.getUint16(8, true)).toBe(513);
    expect(view.getUint16(10, true)).toBe(77);
    expect(view.getUint16(12, true)).toBe(15);

    const noWar = new DataView(encodeClientAction(1, 2, 0, 12, false));
    expect(noWar.byteLength).toBe(8);
    expect(noWar.getUint8(6)).toBe(12);
    expect(noWar.getUint8(7)).toBe(0);

    const noWarWithActor = new DataView(encodeClientAction(1, 2, 1, 12, false, undefined, 42));
    expect(noWarWithActor.byteLength).toBe(10);
    expect(noWarWithActor.getUint8(5)).toBe(1);
    expect(noWarWithActor.getUint8(7)).toBe(0);
    expect(noWarWithActor.getUint16(8, true)).toBe(42);
  });

  it('encodeClientBatchAction and encodeClientBatchEnd serialize 18-byte and 5-byte LE frames', () => {
    const batchBuf = encodeClientBatchAction(420, 777, 2, 0xff, true, 0x12345678, 514, 88, 22);
    expect(batchBuf.byteLength).toBe(18);
    const bv = new DataView(batchBuf);
    expect(bv.getUint8(0)).toBe(OP_CLIENT_BATCH_ACTION);
    expect(bv.getUint16(1, true)).toBe(420);
    expect(bv.getUint16(3, true)).toBe(777);
    expect(bv.getUint8(5)).toBe(2);
    expect(bv.getUint8(6)).toBe(0xff);
    expect(bv.getUint8(7)).toBe(1);
    expect(bv.getUint32(8, true)).toBe(0x12345678);
    expect(bv.getUint16(12, true)).toBe(514);
    expect(bv.getUint16(14, true)).toBe(88);
    expect(bv.getUint16(16, true)).toBe(22);

    const batchNoWar = new DataView(
      encodeClientBatchAction(10, 20, 0, 5, false, 99, undefined, 77)
    );
    expect(batchNoWar.byteLength).toBe(14);
    expect(batchNoWar.getUint8(7)).toBe(0);
    expect(batchNoWar.getUint32(8, true)).toBe(99);
    expect(batchNoWar.getUint16(12, true)).toBe(77);

    const batchWithCond = new DataView(
      encodeClientBatchAction(10, 20, 0, 5, false, 99, undefined, 77, undefined, {
        targetLayers: 3,
        reinforceOnly: true,
      })
    );
    expect(batchWithCond.byteLength).toBe(16);
    expect(batchWithCond.getUint16(12, true)).toBe(77);
    expect(batchWithCond.getUint8(14)).toBe(3);
    expect(batchWithCond.getUint8(15)).toBe(1);

    for (const cap of [0, 514]) {
      const capped = new DataView(encodeClientBatchAction(10, 20, 0, 5, false, 99, undefined, 77, cap));
      expect(capped.byteLength).toBe(18);
      expect(capped.getUint8(7)).toBe(0);
      expect(capped.getUint16(12, true)).toBe(77);
      expect(capped.getUint16(14, true)).toBe(0);
      expect(capped.getUint16(16, true)).toBe(cap);
    }
    const endBuf = encodeClientBatchEnd(0x12345678);
    expect(endBuf.byteLength).toBe(5);
    const ev = new DataView(endBuf);
    expect(ev.getUint8(0)).toBe(OP_CLIENT_BATCH_END);
    expect(ev.getUint32(1, true)).toBe(0x12345678);
  });

  it('phaseFromCode maps 0/1/2 and falls back to frozen', () => {
    expect(phaseFromCode(0)).toBe('preparation');
    expect(phaseFromCode(1)).toBe('active');
    expect(phaseFromCode(2)).toBe('frozen');
    expect(phaseFromCode(99)).toBe('frozen');
  });

  it('computeEffectiveApBounds matches server rounding and clamping rules', () => {
    const baseCfg = {
      initial_ap: 30,
      max_ap: 100,
      refill_min: 6,
      refill_max: 12,
      endgame_threshold_pct: 20,
      endgame_ap_multiplier: 2.0,
    };

    expect(computeEffectiveApBounds(baseCfg, false)).toEqual({
      maxAp: 100,
      refillMin: 6,
      refillMax: 12,
      boostApplied: false,
    });
    expect(
      computeEffectiveApBounds({ ...baseCfg, endgame_threshold_pct: 0 }, true).boostApplied
    ).toBe(false);
    expect(
      computeEffectiveApBounds({ ...baseCfg, endgame_ap_multiplier: 1.0 }, true).boostApplied
    ).toBe(false);

    expect(computeEffectiveApBounds(baseCfg, true)).toEqual({
      maxAp: 100,
      refillMin: 12,
      refillMax: 24,
      boostApplied: true,
    });

    // refill が上限を超える場合は maxAp へクランプされ、AP上限自体は変わらないこと
    expect(
      computeEffectiveApBounds(
        { ...baseCfg, max_ap: 10, refill_min: 6, refill_max: 10, endgame_ap_multiplier: 1.5 },
        true
      )
    ).toEqual({
      maxAp: 10,
      refillMin: 9,
      refillMax: 10,
      boostApplied: true,
    });
    expect(
      computeEffectiveApBounds(
        { ...baseCfg, max_ap: 10, refill_min: 8, refill_max: 10, endgame_ap_multiplier: 1.5 },
        true
      )
    ).toEqual({
      maxAp: 10,
      refillMin: 10,
      refillMax: 10,
      boostApplied: true,
    });
  });

  it('normalizeAutoPaintTargets normalizes null inputs and cell colors', () => {
    expect(normalizeAutoPaintTargets(null)).toEqual({ rects: [], cells: [] });
    expect(normalizeAutoPaintTargets(undefined)).toEqual({ rects: [], cells: [] });

    const normalized = normalizeAutoPaintTargets({
      rects: [
        { x1: 1, y1: 2, x2: 5, y2: 6 },
        { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 9 },
      ],
      cells: [
        { x: 7, y: 8 },
        { x: 9, y: 10, color_id: 21 },
      ],
    });

    expect(normalized.rects).toEqual([
      { x1: 1, y1: 2, x2: 5, y2: 6 },
      { x1: 10, y1: 10, x2: 12, y2: 12, color_id: 9 },
    ]);
    expect(normalized.cells).toEqual([
      { x: 7, y: 8 },
      { x: 9, y: 10, color_id: 21 },
    ]);
  });

  it('getJoinPolicyLabel maps join policy codes to Japanese labels', () => {
    expect(getJoinPolicyLabel(JOIN_POLICY_OPEN)).toBe('自由参加');
    expect(getJoinPolicyLabel(JOIN_POLICY_APPROVAL)).toBe('参加許可制');
    expect(getJoinPolicyLabel(JOIN_POLICY_CLOSED)).toBe('参加禁止');
    expect(getJoinPolicyLabel(undefined)).toBe('自由参加');
    expect(getJoinPolicyLabel(99)).toBe('自由参加');
  });

  it('pickDistinctColorId maximizes minimum RGB distance from used colors', () => {
    expect(pickDistinctColorId(new Set())).toBe(0);
    const afterRed = pickDistinctColorId(new Set([0]));
    expect(afterRed).not.toBe(1);
    const second = pickDistinctColorId(new Set([0, afterRed]));
    expect(second).not.toBe(0);
    expect(second).not.toBe(afterRed);
  });
});

it('同盟支援オフを単発・一括の条件と自動塗り設定で保持する', () => {
  const off = { disableAllianceSupport: true };
  const single = encodeClientAction(1, 2, 0, 0, false, undefined, 3, undefined, off);
  const batch = encodeClientBatchAction(1, 2, 0, 0, false, 4, undefined, 3, undefined, {
    ...off, reinforceOnly: true,
  });
  expect(new DataView(single).getUint8(11)).toBe(0x80);
  expect(new DataView(batch).getUint8(15)).toBe(0x81);
  const targets = { rects: [], cells: [], alliance_support: false };
  expect(normalizeAutoPaintTargets(targets)).toEqual(targets);
});

it('一括塗りは開戦確認の有無にかかわらずAP上限と予定領有者を送信する', () => {
  for (const confirm of [false, true]) {
    const view = new DataView(encodeClientBatchAction(1, 2, 0, 0, confirm, 4, 2, 1, 10, { expectedOwner: 300 }));
    expect(view.byteLength).toBe(confirm ? 22 : 20);
    expect(view.getUint16(16, true)).toBe(10);
    expect(view.getUint16(view.byteLength - 2, true)).toBe(300);
  }
});

it('単発非開戦のAP上限と単発・一括開戦確認の warScopeVersion をエンコードする', () => {
  const singleNonWar = new DataView(encodeClientAction(10, 20, 0, 3, false, undefined, 5, 1));
  expect(singleNonWar.byteLength).toBe(14);
  expect(singleNonWar.getUint16(8, true)).toBe(5);
  expect(singleNonWar.getUint16(12, true)).toBe(1);

  const scope = 0x123456789abcdef0n;
  const singleWar = new DataView(encodeClientAction(10, 20, 0, 3, true, 2, 1, 7, undefined, scope));
  expect(singleWar.byteLength).toBe(24);
  expect(singleWar.getUint16(12, true)).toBe(7);
  expect(singleWar.getBigUint64(16, true)).toBe(scope);

  const batchWar = new DataView(
    encodeClientBatchAction(10, 20, 0, 3, true, 99, 2, 1, 7, { expectedOwner: 2 }, scope)
  );
  expect(batchWar.byteLength).toBe(30);
  expect(batchWar.getUint16(20, true)).toBe(2);
  expect(batchWar.getBigUint64(22, true)).toBe(scope);
});

describe('computeDevelopApCost & computeCellTickIncome', () => {
  it('線形APコストと中核のみの産出量を計算する', () => {
    expect(computeDevelopApCost(0)).toBe(50);
    expect(computeDevelopApCost(1)).toBe(50);
    expect(computeDevelopApCost(2)).toBe(100);
    expect(computeDevelopApCost(3)).toBe(150);
    expect(computeDevelopApCost(4)).toBe(200);
    let total = 0;
    for (let d = 1; d < 5; d++) total += computeDevelopApCost(d);
    expect(total).toBe(500);

    expect(
      computeDevelopApCost(3, {
        dev_ap_base_cost: 50,
      })
    ).toBe(150);
    expect(computeCellTickIncome(false, 1)).toBe(0);
    expect(computeCellTickIncome(false, 5)).toBe(0);
    expect(computeCellTickIncome(true, 1)).toBe(10);
    expect(computeCellTickIncome(true, 2)).toBe(25);
    expect(computeCellTickIncome(true, 3)).toBe(50);
    expect(computeCellTickIncome(true, 4)).toBe(100);
    expect(computeCellTickIncome(true, 5)).toBe(200);
  });
});

it('一括強化の開始層は所有者付き塗りの末尾だけに追加する', () => {
  const encode = (from?: number, mode: 0 | 1 | 2 = 0) =>
    new Uint8Array(encodeClientBatchAction(1, 2, mode, 3, false, 4, undefined, 5, 99, {
      expectedOwner: 300, targetLayers: 100, reinforceOnly: true, reinforceFrom: from,
    }));
  expect(encode()).toHaveLength(20);
  expect(encode(1)).toEqual(new Uint8Array([...encode(), 1]));
  expect(encode(1, 2).slice(14)).toEqual(new Uint8Array([100, 1, 99, 0, 44, 1, 1]));
  for (const from of [0, 100, 101, 1.5]) expect(() => encode(from)).toThrow();
  expect(() => encode(1, 1)).toThrow();
});

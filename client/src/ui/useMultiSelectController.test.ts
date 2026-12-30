import {
  cancelMultiSelectPointer, handleMultiSelectPointerDown, handleMultiSelectPointerMove, handleMultiSelectPointerUp,
  interruptMultiSelectForPinch, type MultiSelectPointerDeps,
} from './hooks/canvasInteraction/multiSelectPointer';
import { makeDeps } from './hooks/gameWorkers/netWorkerHandler.testHelpers';
import { createNetWorkerMessageHandler } from './hooks/gameWorkers/netWorkerHandler';
import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from './testFakeDom';
import { describe, expect, it, vi } from 'vitest';
import { buildWarAdjacencyMap } from '../shared/encirclement';
import { DEFAULT_COST_CONFIG, planMultiSelectExecution } from '../shared/multiPaint';
import { useMapPreferences } from './hooks/useMapPreferences';
import {
  CELL_BYTES,
  FALLBACK_PATCH_STRIDE,
  DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
  DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS,
  type UserProfile,
} from '../shared/protocol';
import { createBoardBuffers } from '../shared/sab';
import {
  applyBatchDiscountDebtUpdate,
  BATCH_END_RECOVERY_MAX_ATTEMPTS,
  BatchDiscountDebtState,
  BatchEncirclementCacheState,
  checkLiveCellEncircledForBatch,
  checkLiveOverseasCoastalAccessForBatch,
  computeMultiSelectPlanDelayMs,
  useMultiSelectController,
  type UseMultiSelectControllerDeps,
  isSameBatchCostConfig,
  isSameBatchEncirclementCaptureTicks,
} from './useMultiSelectController';

function setBoardCell(
  raw: Uint8Array,
  boardSize: number,
  x: number,
  y: number,
  opts: { terrain: number; factionId: number; layers?: number; isCore?: boolean }
): void {
  const off = (y * boardSize + x) * CELL_BYTES;
  raw[off] = opts.terrain & 0x01;
  raw[off + 1] = 1;
  raw[off + 2] = opts.layers ?? 0;
  raw[off + 3] = opts.isCore ? 0x01 : 0;
  raw[off + 4] = opts.factionId & 0xff;
  raw[off + 5] = (opts.factionId >> 8) & 0xff;
  raw[off + 6] = 0;
  raw[off + 7] = 0;
}

function createCoastalEncircledBoard(size = 12): Uint8Array {
  const raw = new Uint8Array(size * size * CELL_BYTES);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1, factionId: 0 });
    }
  }
  setBoardCell(raw, size, 5, 3, { terrain: 1, factionId: 2, layers: 10, isCore: false });
  for (const [dx, dy] of [
    [-1, 0],
    [1, 0],
    [-1, 1],
    [0, 1],
    [1, 1],
  ]) {
    setBoardCell(raw, size, 5 + dx, 3 + dy, {
      terrain: 1,
      factionId: 1,
      layers: 1,
      isCore: dx === -1 && dy === 0,
    });
  }
  return raw;
}

describe('isSameBatchCostConfig', () => {
  it('攻撃割引率が一致すれば true、変更時は false を返す', () => {
    const base = { ...DEFAULT_COST_CONFIG };
    const explicitDefault = {
      ...DEFAULT_COST_CONFIG,
      encirclement_attack_discount_pct: DEFAULT_ENCIRCLEMENT_ATTACK_DISCOUNT_PCT,
    };

    expect(isSameBatchCostConfig(base, explicitDefault)).toBe(true);
    expect(
      isSameBatchCostConfig(explicitDefault, {
        ...DEFAULT_COST_CONFIG,
        encirclement_attack_discount_pct: 20,
      })
    ).toBe(false);
    expect(
      isSameBatchCostConfig(explicitDefault, {
        ...DEFAULT_COST_CONFIG,
        encirclement_attack_discount_pct: 0,
      })
    ).toBe(false);
  });
});

describe('isSameBatchEncirclementCaptureTicks', () => {
  it('undefined とデフォルト値を同一扱いし、変更時は false を返す', () => {
    expect(isSameBatchEncirclementCaptureTicks(undefined, DEFAULT_ENCIRCLEMENT_CAPTURE_TICKS)).toBe(
      true
    );
    expect(isSameBatchEncirclementCaptureTicks(5, 5)).toBe(true);
    expect(isSameBatchEncirclementCaptureTicks(5, 3)).toBe(false);
    expect(isSameBatchEncirclementCaptureTicks(undefined, 0)).toBe(false);
  });
});

describe('checkLiveCellEncircledForBatch', () => {
  it('SAB で同一 seq の間は全盤面コピーを省略してスナップショットを再利用する', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };
    const subSpy = vi.spyOn(raw, 'subarray');

    const res1 = checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state);
    expect(res1).toEqual({ ok: true, encircled: true });
    expect(subSpy).toHaveBeenCalledTimes(1);

    const res2 = checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state);
    expect(res2).toEqual({ ok: true, encircled: true });
    expect(subSpy).toHaveBeenCalledTimes(1);
  });

  it('SAB で seq 更新時は再コピーと発進港キャッシュ無効化を行い非包囲へ切り替わる', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    expect(checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state)).toEqual({
      ok: true,
      encircled: true,
    });

    // 対岸に勢力2の中核を追加して海上補給線を通す
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    ctrl[0] = 4;

    expect(checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state)).toEqual({
      ok: true,
      encircled: false,
    });
    expect(state.cacheSeq).toBe(4);
  });

  it('SAB 書き込み競合時は ok: false を返し cacheSeq を -1 へリセットする', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    expect(checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state)).toEqual({
      ok: true,
      encircled: true,
    });
    expect(state.cacheSeq).toBe(2);

    ctrl[0] = 5;
    expect(checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state)).toEqual({
      ok: false,
    });
    expect(state.cacheSeq).toBe(-1);
  });

  it('非 SAB で fallbackRev 更新時は発進港キャッシュを無効化し非包囲へ切り替わる', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl: undefined, fallbackRev: 0 }, size, 5, 3, warAdj, state)
    ).toEqual({ ok: true, encircled: true });

    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl: undefined, fallbackRev: 1 }, size, 5, 3, warAdj, state)
    ).toEqual({ ok: true, encircled: false });
    expect(state.cacheSeq).toBe(1);
  });

  it('未反映の先行ステップを virtualOwned として渡すと包囲成立を即時反映する', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    // 包囲辺の1マス (6, 3) を空き地のままにしておき、未反映の先行取得として渡す
    setBoardCell(raw, size, 6, 3, { terrain: 1, factionId: 0, layers: 0 });
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl: undefined, fallbackRev: 0 }, size, 5, 3, warAdj, state)
    ).toEqual({ ok: true, encircled: false });

    const pendingKeys = new Set<number>([3 * size + 6]);
    expect(
      checkLiveCellEncircledForBatch(
        { rawCells: raw, ctrl: undefined, fallbackRev: 0 },
        size,
        5,
        3,
        warAdj,
        state,
        { keys: pendingKeys, factionId: 1 }
      )
    ).toEqual({ ok: true, encircled: true });
  });

  it.each(['terrainRev', 'rawCells', 'ctrl'])('同サイズで %s が変わると海域キャッシュを作り直す', (changed) => {
    const size = 12;
    // マップ1: x=5 の陸の壁で左海(x=0..4)と右海(x=6..11)が分断されている
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      setBoardCell(raw, size, 5, y, { terrain: 1, factionId: 0 });
    }
    setBoardCell(raw, size, 2, 2, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 9, 2, { terrain: 1, factionId: 2, layers: 1 });

    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    expect(
      checkLiveOverseasCoastalAccessForBatch(
        { rawCells: raw, ctrl, terrainRev: 0 },
        size,
        9,
        2,
        1,
        state
      )
    ).toEqual({ ok: true, accessible: false });

    state.minRefreshIntervalMs = 10000;
    const next = {
      rawCells: changed === 'rawCells' ? raw.slice() : raw,
      ctrl: changed === 'ctrl' ? ctrl.slice() : ctrl,
      terrainRev: changed === 'terrainRev' ? 1 : 0,
    };
    // 陸の壁を取り払って単一海域へ変更する
    for (let y = 0; y < size; y++) {
      setBoardCell(next.rawCells, size, 5, y, { terrain: 0, factionId: 0 });
    }
    expect(
      checkLiveOverseasCoastalAccessForBatch(
        next,
        size,
        9,
        2,
        1,
        state
      )
    ).toMatchObject({ ok: true, accessible: true });
    expect(state.terrainRev).toBe(next.terrainRev);
  });

  it('checkLiveOverseasCoastalAccessForBatch は最短海越え距離と同率最短港・先行獲得港を返す', () => {
    const size = 20;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    // 敵沿岸 T=(12, 10)
    setBoardCell(raw, size, 12, 10, { terrain: 1, factionId: 2, layers: 1 });
    // 同率最短の自勢力沿岸 P1=(6, 10) と P2=(6, 16)（どちらも T からチェビシェフ距離 6）
    setBoardCell(raw, size, 6, 10, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 6, 16, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    // 遠い自勢力沿岸 P3=(2, 10)（距離 10）
    setBoardCell(raw, size, 2, 10, { terrain: 1, factionId: 1, layers: 1 });
    // 先行獲得される空き地沿岸 P4=(9, 10)（距離 3）
    setBoardCell(raw, size, 9, 10, { terrain: 1, factionId: 0, layers: 0 });

    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    const baseRes = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl: undefined, fallbackRev: 0, terrainRev: 0 },
      size,
      12,
      10,
      1,
      state
    );
    expect(baseRes.ok).toBe(true);
    if (baseRes.ok && baseRes.accessible) {
      expect(baseRes.seaDist).toBe(6);
      expect(baseRes.ports).toHaveLength(2);
      expect(baseRes.ports).toEqual(
        expect.arrayContaining([
          { x: 6, y: 10 },
          { x: 6, y: 16 },
        ])
      );
    } else {
      throw new Error('expected accessible overseas result');
    }

    // 孤立の先行獲得沿岸 P4=(9, 10)（海上補給のみ）は発進港にならないため既存の距離 6 を維持する
    const extraKeys = new Set<number>([10 * size + 9]);
    const isolatedRes = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl: undefined, fallbackRev: 0, terrainRev: 0 },
      size,
      12,
      10,
      1,
      state,
      extraKeys
    );
    expect(isolatedRes).toEqual({
      ok: true,
      accessible: true,
      seaDist: 6,
      ports: expect.arrayContaining([
        { x: 6, y: 10 },
        { x: 6, y: 16 },
      ]),
    });

    // 中核化予定 (extraCoreKeys) に含まれる先行獲得沿岸 P4=(9, 10) は距離 3 の港として採用される
    const coreExtraRes = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl: undefined, fallbackRev: 0, terrainRev: 0 },
      size,
      12,
      10,
      1,
      state,
      extraKeys,
      size,
      undefined,
      extraKeys
    );
    expect(coreExtraRes).toEqual({
      ok: true,
      accessible: true,
      seaDist: 3,
      ports: [{ x: 9, y: 10 }],
    });
  });

  it('minRefreshIntervalMs 指定時は TTL 内の SAB seq 進行・SeqLock 競合でも直近スナップショットを再利用する', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    const ctrl = new Int32Array(new ArrayBuffer(16));
    const warAdj = buildWarAdjacencyMap([[1, 2]]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
      minRefreshIntervalMs: 250,
    };

    const first = checkLiveCellEncircledForBatch(
      { rawCells: raw, ctrl, fallbackRev: 0, terrainRev: 1 },
      size,
      5,
      3,
      warAdj,
      state
    );
    expect(first).toEqual({ ok: true, encircled: true });

    // TTL 内なら seq が進んでも直近コピーを再利用する（8MB 再コピーを省略）
    ctrl[0] = 2;
    setBoardCell(raw, size, 5, 4, { terrain: 1, factionId: 2, layers: 10, isCore: true });
    const withinTtl = checkLiveCellEncircledForBatch(
      { rawCells: raw, ctrl, fallbackRev: 0, terrainRev: 1 },
      size,
      5,
      3,
      warAdj,
      state
    );
    expect(withinTtl).toEqual({ ok: true, encircled: true });

    // 書き込み中（奇数 seq）で SeqLock 競合しても直近スナップショットへフォールバックし失敗しない
    ctrl[0] = 3;
    state.capturedAtMs = Date.now() - 1000;
    const duringContention = checkLiveCellEncircledForBatch(
      { rawCells: raw, ctrl, fallbackRev: 0, terrainRev: 1 },
      size,
      5,
      3,
      warAdj,
      state
    );
    expect(duringContention).toEqual({ ok: true, encircled: true });
  });

  it('capturedAtMs リセット後は 250ms TTL 内でも SAB 更新を再読込し、先行反映済みの海越え侵攻を誤スキップしない', () => {
    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    // 左陸地 (x <= 5) と右陸地 (x >= 10)、間 (6..9) は海
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        if (x <= 5 || x >= 10) {
          setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0, layers: 0 });
        }
      }
    }
    // 敵沿岸 (10, 5)
    setBoardCell(raw, size, 10, 5, { terrain: 1, factionId: 2, layers: 1 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
      minRefreshIntervalMs: 250,
    };

    // 初期状態では自勢力港がないため海越え不可（t=0 で scratchCopy キャッシュ）
    const before = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl, fallbackRev: 0, terrainRev: 1 },
      size,
      10,
      5,
      1,
      state
    );
    expect(before).toEqual({ ok: true, accessible: false });

    // 250ms 以内に先行マス (5, 5) が SAB へ反映され pendingReflectKeys から卒業したケース
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    ctrl[0] = 2;
    state.capturedAtMs = undefined;

    const after = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl, fallbackRev: 0, terrainRev: 1 },
      size,
      10,
      5,
      1,
      state
    );
    expect(after).toEqual({
      ok: true,
      accessible: true,
      seaDist: 5,
      ports: [{ x: 5, y: 5 }],
    });
  });

  it('非正方形盤面 (20×10) で包囲判定と海越え沿岸判定が正しく動作する', () => {
    const bw = 20;
    const bh = 10;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    // 左陸地 (x <= 5) と右陸地 (x >= 10)、間 (6..9) は海
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        if (x <= 5 || x >= 10) {
          setBoardCell(raw, bw, x, y, { terrain: 1, factionId: 0, layers: 0 });
        }
      }
    }
    // 自勢力港 (5, 4) と敵沿岸中核 (10, 4)
    setBoardCell(raw, bw, 5, 4, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, bw, 10, 4, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    // 敵孤立マス (15, 5) の周囲8マスを自勢力 (1) で包囲
    setBoardCell(raw, bw, 15, 5, { terrain: 1, factionId: 2, layers: 1 });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setBoardCell(raw, bw, 15 + dx, 5 + dy, { terrain: 1, factionId: 1, layers: 1 });
      }
    }

    const warAdj = new Map<number, Set<number>>([
      [1, new Set([2])],
      [2, new Set([1])],
    ]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };

    const seaRes = checkLiveOverseasCoastalAccessForBatch(
      { rawCells: raw, ctrl: undefined, fallbackRev: 1, terrainRev: 1 },
      bw,
      10,
      4,
      1,
      state,
      undefined,
      bh
    );
    expect(seaRes).toEqual({
      ok: true,
      accessible: true,
      seaDist: 5,
      ports: [{ x: 5, y: 4 }],
    });

    const encRes = checkLiveCellEncircledForBatch(
      { rawCells: raw, ctrl: undefined, fallbackRev: 1, terrainRev: 1 },
      bw,
      15,
      5,
      warAdj,
      state,
      undefined,
      bh
    );
    expect(encRes).toEqual({ ok: true, encircled: true });
  });

  it('参戦同盟の海上補給と離脱・発進港喪失後のキャッシュ無効化を正しく反映する', () => {
    const size = 12;
    const raw = createCoastalEncircledBoard(size);
    // 対岸 (5,1) に参戦同盟・勢力3の発進港（中核）を配置
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 3, layers: 1, isCore: true });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;
    const warAdj = buildWarAdjacencyMap([
      [1, 2],
      [1, 3],
    ]);
    const state: BatchEncirclementCacheState = {
      scratchCopy: undefined,
      cache: undefined,
      cacheSeq: -1,
    };
    const allySupply = { '2:1': [3] };

    // 参戦同盟あり・発進港あり: 非包囲
    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state, undefined, size, allySupply)
    ).toEqual({ ok: true, encircled: false });

    // 同盟離脱 (seaSupplySupport なし): 包囲中
    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state, undefined, size, undefined)
    ).toEqual({ ok: true, encircled: true });

    // 発進港喪失 + seq 更新: キャッシュ無効化され seaSupplySupport ありでも包囲中へ切り替わる
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 0, layers: 0, isCore: false });
    ctrl[0] = 4;
    expect(
      checkLiveCellEncircledForBatch({ rawCells: raw, ctrl }, size, 5, 3, warAdj, state, undefined, size, allySupply)
    ).toEqual({ ok: true, encircled: true });
  });
});

describe('computeMultiSelectPlanDelayMs', () => {
  it('初回はデバウンス時間、連続更新時は最大待機時間までに必ず発火するよう遅延を短縮する', () => {
    expect(computeMultiSelectPlanDelayMs(null, 1000)).toBe(50);
    expect(computeMultiSelectPlanDelayMs(1000, 1040)).toBe(50);
    expect(computeMultiSelectPlanDelayMs(1000, 1120)).toBe(30);
    expect(computeMultiSelectPlanDelayMs(1000, 1150)).toBe(0);
    expect(computeMultiSelectPlanDelayMs(1000, 1300)).toBe(0);
  });
});

function withLargeBoard(sab: boolean, check: (ctx: {
  pointer: MultiSelectPointerDeps;
  forwardPlans: (send: (msg: object) => void) => void;
  current: () => ReturnType<typeof useMultiSelectController>;
  buffers: ReturnType<typeof createBoardBuffers>;
  requests: number[];
  setAp: (ap: number, rerender?: boolean) => void;
  setSupport: (enabled: boolean) => void;
  connect: () => { sent: number[]; reconnect: () => void; raiseCost: () => void };
  addToast: ReturnType<typeof vi.fn>;
}) => void) {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  const host = doc.body as unknown as Element;
  const requests: number[] = [];
  let forward: ((msg: object) => void) | undefined;
  const worker = {
    postMessage(msg: { type: string; requestId: number }) {
      if (msg.type === 'planMultiSelect') requests.push(msg.requestId);
      forward?.(msg);
    },
  };
  const user = { id: 7, logout_id: 'a', faction_id: 1, ap: 20, permissions: { can_recolor: true } };
  const state = {
    user, boardWidth: 1000, boardHeight: 500, actionMode: 0, multiSupport: true, myWarSet: new Set<number>(),
    season: { phase: 'active', cost_config: { ...DEFAULT_COST_CONFIG, reinforce_cost: 1 } },
    diplomacy: { wars: [] }, factions: Array.from({ length: 30 }, (_, i) => ({ id: i + 1, initial_core_used: 0 })),
  };
  vi.stubGlobal('self', { crossOriginIsolated: sab });
  const buffers = createBoardBuffers(1000, 500);
  buffers.rawCells[1001 * CELL_BYTES] = 1;
  const sent: number[] = [];
  const deps = {
    user, actionMode: 0, seasonPhase: 'active', stateRef: { current: state },
    sentActionQueueRef: { current: [] },
    wsConnectedRef: { current: false }, wsGenRef: { current: 1 },
    nextActionIdRef: { current: 0 }, unmountedRef: { current: false },
    netWorkerRef: { current: { postMessage(msg: { type: string; x: number }) {
      if (msg.type === 'sendAction') sent.push(msg.x);
    } } },
    logicWorkerRef: { current: worker }, buffersRef: { current: buffers }, boardSyncedRef: { current: true },
    timelapseModeRef: { current: false }, autoPaintEditActiveRef: { current: false },
    selectedInfoRef: { current: null }, notifyInspectListeners: vi.fn(), setSelectedCell: vi.fn(),
    setEyedropperActive: vi.fn(), setPaintPaletteOpen: vi.fn(), requestOverlayRedraw: vi.fn(),
    addToast: vi.fn(),
  };
  let controller!: ReturnType<typeof useMultiSelectController>;
  function Host() {
    controller = useMultiSelectController(deps as unknown as UseMultiSelectControllerDeps);
    return null;
  }
  try {
    act(() => render(h(Host, {}), host));
    act(() => controller.enterMultiSelectMode());
    const plan = {
      ...controller.multiSelectPlan!,
      skipped: [{ x: 1, y: 1, key: 1001, reason: '隣接なし' }],
    };
    act(() => { controller.addMultiSelectCells([{ x: 1, y: 1 }]); });
    vi.advanceTimersByTime(50);
    act(() => { controller.applyMultiSelectPlanResult(requests[0], plan); });
    expect(controller.multiSelectPlanPending).toBe(false);

    expect(buffers.sabEnabled).toBe(sab);
    check({
      current: () => controller, buffers, requests, addToast: deps.addToast,
      forwardPlans(send) { forward = send; },
      pointer: { ...deps, ...controller, rendererRef: { current: {
        screenToBoard: (x: number, y: number) => ({ x, y }),
      } } } as unknown as MultiSelectPointerDeps,
      connect() {
        deps.wsConnectedRef.current = true;
        return {
          sent,
          reconnect() { deps.wsGenRef.current++; },
          raiseCost() {
            state.season.cost_config = { ...state.season.cost_config, reinforce_cost: 10 };
            act(() => render(h(Host, {}), host));
          },
        };
      },
      setSupport(enabled) {
        state.multiSupport = enabled;
        act(() => render(h(Host, {}), host));
      },
      setAp(ap, rerender = true) {
        deps.user = state.user = { ...state.user, ap };
        if (rerender) act(() => render(h(Host, {}), host));
      },
    });
  } finally {
    render(null, host);
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
}

it.each(['pan', 'space'])('%s を移動イベントなしで往復してもブラシを再開しない', mode => {
  withLargeBoard(false, ({ current }) => {
    const c = current();
    const draft = c.multiSelectCellsRef.current;
    c.multiSelectCellStrokeRef.current = {
      active: true, pointerId: 1, pointerType: 'mouse', mode: 'add', visited: new Set([1001]),
      lastX: 1, lastY: 1, snapshotBefore: new Map(), startedAt: 0, movedCell: false,
      lastSoundAt: 0, limitNotified: false,
    };
    act(() => {
      if (mode === 'pan') {
        c.setMultiSelectTool('pan');
        c.setMultiSelectTool('cell');
      } else {
        c.setMultiSelectSpacePan(true);
        c.setMultiSelectSpacePan(false);
      }
    });
    expect(c.multiSelectCellStrokeRef.current).toBeNull();
    expect(c.multiSelectCellsRef.current).toBe(draft);
  });
});

it.each([true, false])('通常塗りは遠隔の純色10差分で再予約せず、混合・世代不明なら再計算する SAB=%s', sab => {
  withLargeBoard(sab, ({ current, buffers, requests, addToast }) => {
    const plan = current().multiSelectPlan!;
    const { deps: network } = makeDeps({
      buffersRef: { current: buffers }, boardSyncedRef: { current: true },
      scheduleMultiSelectPlanRef: current().scheduleMultiSelectPlanRef,
    });
    const handler = createNetWorkerMessageHandler(network, vi.fn());
    const send = (boardVersion: number, recolorOnly: boolean, bufferGen?: number) => {
      const patch = new Uint8Array(FALLBACK_PATCH_STRIDE);
      patch[5] = boardVersion;
      if (!recolorOnly) patch[6] = 1;
      if (sab) buffers.rawCells.set(patch.subarray(4, 4 + CELL_BYTES));
      act(() => handler({ data: {
        type: sab ? 'dirtyRect' : 'dirtyRectFallback', boardVersion, recolorOnly, bufferGen,
        boardWidth: 1000, boardHeight: 500, minX: 0, minY: 0, maxX: 0, maxY: 0,
        writtenSeq: boardVersion * 2, count: 1, encirclementInvalidatedCells: [],
        dirtyCells: patch.slice(0, 12).buffer, patchBytes: patch.buffer,
      }} as MessageEvent));
      vi.advanceTimersByTime(200);
    };
    for (let i = 1; i <= 10; i++) send(i, true, 1);
    expect(requests).toHaveLength(1);
    expect(current().multiSelectPlan).toBe(plan);
    expect(current().multiSelectPlanPending).toBe(false);
    send(11, false, 1);
    expect(requests).toHaveLength(2);
    current().handleRequestExecuteMultiSelect();
    expect(addToast).not.toHaveBeenCalled();
    send(12, true);
    expect(requests).toHaveLength(3);
    expect(current().applyMultiSelectPlanResult(requests[1], plan)).toBe(false);
  });
});

it('AP増減だけなら通常・非開戦の不足判定だけを更新し、応答競合時も最新APを使う', () => {
  withLargeBoard(false, ({ current, requests, setAp, addToast }) => {
    const base = current().multiSelectPlan!;
    const item = {
      x: 1, y: 1, key: 1001, kind: 'claim' as const, colorId: null, costAp: 5,
      isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0, targetFactionId: 0,
      needsWarConfirm: false, order: 0,
    };
    const plan = {
      ...base, skipped: [], executable: [item], totalCostAp: 10,
      withoutWar: { ...base, executable: [item], totalCostAp: 5, blockedCount: 0 },
    };
    act(() => current().scheduleMultiSelectPlanRef.current());
    vi.advanceTimersByTime(200);
    act(() => { current().applyMultiSelectPlanResult(requests[1], plan); });
    const balances = [9, 5, 4, 10, 11, 1, 5, 0, 10, 20];
    const flags = balances.map(ap => {
      setAp(ap);
      vi.advanceTimersByTime(200);
      const result = current().multiSelectPlan!;
      expect(result.executable).toBe(plan.executable);
      return [result.insufficientAp, result.withoutWar?.insufficientAp];
    });
    expect(requests).toHaveLength(2);
    expect(flags).toEqual(balances.map(ap => [ap < 10, ap < 5]));
    setAp(2, false);
    current().handleRequestExecuteMultiSelect();
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('APが不足'), 'error');
    act(() => current().scheduleMultiSelectPlanRef.current());
    vi.advanceTimersByTime(200);
    setAp(5);
    act(() => { expect(current().applyMultiSelectPlanResult(requests[2], plan)).toBe(true); });
    expect(current().multiSelectPlan).toMatchObject({
      insufficientAp: true, withoutWar: { insufficientAp: false },
    });
    vi.advanceTimersByTime(200);
    expect(requests).toHaveLength(3);
  });
});

it('実行可能な複数塗りは連続再見積の予約中・応答待ちも実行操作を受け付ける', () => {
  withLargeBoard(false, ({ current, requests, addToast, setSupport }) => {
    const blocked = current().multiSelectPlan!;
    const plan = {
      ...blocked, skipped: [], totalCostAp: 1, totalActionCount: 1,
      executable: [{
        x: 1, y: 1, key: 1001, kind: 'claim' as const, colorId: null, costAp: 1,
        isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0, targetFactionId: 0,
        needsWarConfirm: false, order: 0,
      }],
    };
    const refresh = () => act(() => current().scheduleMultiSelectPlanRef.current());
    refresh();
    vi.advanceTimersByTime(50);
    act(() => { current().applyMultiSelectPlanResult(requests[1], plan); });
    for (let i = 0; i < 4; i++) {
      refresh();
      expect(current().multiSelectPlanPending).toBe(false);
      vi.advanceTimersByTime(40);
    }
    expect(requests).toHaveLength(3);
    expect(current().multiSelectPlanPendingRef.current).toBe(false);
    current().handleRequestExecuteMultiSelect();
    // クリックが握りつぶされず、一括実行の接続チェックまで進む。
    expect(addToast).toHaveBeenCalledWith(expect.stringContaining('接続されていません'), 'error');
    act(() => { current().applyMultiSelectPlanResult(requests[2], blocked); });
    expect(current().multiSelectPlan).toBe(blocked);
    refresh();
    vi.advanceTimersByTime(50);
    act(() => { current().applyMultiSelectPlanResult(requests[3], plan); });
    expect(current().multiSelectPlanPending).toBe(false);
    setSupport(false);
    expect(current().multiSelectPlanPending).toBe(true);
    current().handleRequestExecuteMultiSelect();
    expect(addToast).toHaveBeenCalledTimes(1);
  });
});

it.each([
  '同条件', 'SAB同条件', '停戦', '保護', '値上げ', '設定変更', '再接続', '盤面変更', '選択変更',
  '新規開戦', '開戦確認後の値上げ', '開戦確認後の停戦', '開戦確認後の同条件',
])(
  '接続中の再見積もりでは最新の全選択を検証して一度だけ開始する（%s）', scenario => {
    withLargeBoard(scenario === 'SAB同条件', ({ current, buffers, requests, connect }) => {
      const { sent, reconnect, raiseCost } = connect();
      const war = scenario.startsWith('開戦確認後');
      const two = scenario.endsWith('停戦') || scenario === '保護';
      const cells = two ? [1, 2] : [1];
      for (const x of cells) {
        setBoardCell(buffers.rawCells, 1000, x, 1, { terrain: 1, factionId: 1, layers: 1 });
      }
      const plan = {
        ...current().multiSelectPlan!, skipped: [], totalCostAp: cells.length,
        warTargets: war ? [{ factionId: 3, cellCount: 1, totalCostAp: 1 }] : [],
        executable: cells.map((x, order) => ({
          x, y: 1, key: 1000 + x, kind: 'reinforce' as const, colorId: null, costAp: 1,
          startLayers: 1, isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0,
          targetFactionId: 1, needsWarConfirm: false, order,
        })),
      };
      const refresh = () => act(() => current().scheduleMultiSelectPlanRef.current());
      if (two) act(() => { current().addMultiSelectCells([{ x: 2, y: 1 }]); });
      else refresh();
      vi.advanceTimersByTime(50);
      const old = requests.at(-1)!;
      act(() => { expect(current().applyMultiSelectPlanResult(old, plan)).toBe(true); });
      if (two) setBoardCell(buffers.rawCells, 1000, 2, 1, { terrain: 1, factionId: 3, layers: 1 });
      if (buffers.ctrl) Atomics.add(buffers.ctrl, 0, 2);
      else buffers.fallbackRev!++;
      refresh();
      const click = () => {
        if (war) void current().runMultiSelectBatch(plan, {
          mode: 0, colorId: 1, approvedWarFactionIds: new Set([3]),
        });
        else current().handleRequestExecuteMultiSelect();
      };
      click();
      click();
      expect(current().multiSelectPlanPending).toBe(false);
      vi.advanceTimersByTime(50);
      const id = requests.at(-1)!;
      expect(id).not.toBe(old);
      expect(current().applyMultiSelectPlanResult(old, plan)).toBe(false);
      expect(sent).toEqual([]);
      if (scenario === '再接続') reconnect();
      if (scenario === '盤面変更') buffers.fallbackRev!++;
      if (scenario === '設定変更') {
        raiseCost();
        expect(current().multiSelectPlanPendingRef.current).toBe(true);
        current().handleRequestExecuteMultiSelect();
      }
      if (scenario === '選択変更') act(() => current().clearMultiSelectCells());
      const latest = two
        ? { ...plan, executable: plan.executable.slice(0, 1), totalCostAp: 1,
            skipped: [{ key: 1002, x: 2, y: 1, reason: scenario }] }
        : scenario.endsWith('値上げ') ? { ...plan, totalCostAp: 10 }
        : scenario === '新規開戦' ? { ...plan, warTargets: [{ factionId: 3, cellCount: 1, totalCostAp: 1 }] }
        : { ...plan };
      act(() => { current().applyMultiSelectPlanResult(id, latest); });
      expect(current().applyMultiSelectPlanResult(id, plan)).toBe(false);
      expect(sent).toEqual(scenario.endsWith('同条件') ? [1] : []);
      if (two) expect(current().multiSelectCellsRef.current.size).toBe(2);
    });
  }
);

it('塗れないマスがある場合は150msで再見積を送り、最新の応答まで表示を保持して操作を止める', () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  const host = doc.body as unknown as Element;
  const requests: number[] = [];
  const worker = {
    postMessage(msg: { type: string; requestId: number }) {
      if (msg.type === 'planMultiSelect') requests.push(msg.requestId);
    },
  };
  const user = { faction_id: 1, ap: 20, permissions: { can_recolor: true } };
  const state = {
    user, boardWidth: 10, boardHeight: 10, actionMode: 0, season: { phase: 'active' },
    diplomacy: { wars: [] }, factions: [],
  };
  const deps = {
    user, actionMode: 0, seasonPhase: 'active', stateRef: { current: state },
    logicWorkerRef: { current: worker }, buffersRef: { current: null },
    timelapseModeRef: { current: false }, autoPaintEditActiveRef: { current: false },
    selectedInfoRef: { current: null }, notifyInspectListeners: vi.fn(), setSelectedCell: vi.fn(),
    setEyedropperActive: vi.fn(), setPaintPaletteOpen: vi.fn(), requestOverlayRedraw: vi.fn(),
    addToast: vi.fn(),
  };
  let controller!: ReturnType<typeof useMultiSelectController>;
  function Host() {
    controller = useMultiSelectController(deps as unknown as UseMultiSelectControllerDeps);
    return null;
  }
  try {
    act(() => render(h(Host, {}), host));
    act(() => controller.enterMultiSelectMode());
    const plan = {
      ...controller.multiSelectPlan!,
      skipped: [{ x: 1, y: 1, key: 11, reason: '隣接なし' }],
    };
    act(() => { controller.addMultiSelectCells([{ x: 1, y: 1 }]); });
    vi.advanceTimersByTime(50);
    act(() => { controller.applyMultiSelectPlanResult(requests[0], plan); });
    expect(controller.multiSelectPlanPending).toBe(false);

    const refresh = () => act(() => controller.scheduleMultiSelectPlanRef.current());
    refresh();
    expect(controller.multiSelectPlanPending).toBe(true);
    expect(controller.multiSelectPlan).toBe(plan);
    controller.removeSkippedFromMultiSelect();
    controller.handleRequestExecuteMultiSelect();
    expect(deps.addToast).not.toHaveBeenCalled();
    expect(controller.multiSelectCellsRef.current.size).toBe(1);
    for (let i = 0; i < 3; i++) {
      vi.advanceTimersByTime(40);
      refresh();
    }
    vi.advanceTimersByTime(29);
    expect(requests).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(requests).toHaveLength(2);

    refresh();
    expect(controller.applyMultiSelectPlanResult(requests[1], plan)).toBe(false);
    expect(controller.applyMultiSelectPlanFailed(requests[1])).toBe(false);
    expect(controller.multiSelectPlanPendingRef.current).toBe(true);
    vi.advanceTimersByTime(50);
    act(() => { controller.applyMultiSelectPlanResult(requests[2], plan); });
    expect(controller.multiSelectPlanPending).toBe(false);
    act(() => controller.removeSkippedFromMultiSelect());
    expect(controller.multiSelectCells.size).toBe(0);
  } finally {
    render(null, host);
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it.each([false, true])('保存した複数選択の支援設定（%s）を初回見積と一括送信の両方に使う', async (enabled) => {
  vi.useFakeTimers();
  vi.stubGlobal('document', new FakeDocument());
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => key === 'seiryokuzu_multi_support' ? (enabled ? '1' : '0') : null,
  });
  const host = document.createElement('div');
  const buffers = createBoardBuffers(10, 10);
  setBoardCell(buffers.rawCells, 10, 0, 1, { terrain: 1, factionId: 1, layers: 1, isCore: true });
  setBoardCell(buffers.rawCells, 10, 1, 1, { terrain: 1, factionId: 0 });
  // 単発・自動塗りは逆の設定にして、複数選択への混入を検出する。
  const user = {
    id: 10, faction_id: 1, ap: 50, permissions: { can_recolor: true },
    auto_paint_targets: { rects: [], cells: [], alliance_support: !enabled },
  };
  const state = {
    user, boardWidth: 10, boardHeight: 10, actionMode: 0, selectedColorId: 1, paintColorId: null,
    singleSupport: !enabled, multiSupport: undefined as boolean | undefined,
    factions: [{ id: 1, initial_core_used: 0 }, { id: 3, initial_core_used: 0 }],
    diplomacy: { wars: [], truces: [], alliances: [{ id: 1, members: [1, 3] }] },
    myWarSet: new Set<number>(),
    season: { season_id: 1, phase: 'active', cost_config: DEFAULT_COST_CONFIG, game_rules: { max_layers: 10 } },
  };
  type PlannerArgs = Parameters<typeof planMultiSelectExecution>;
  type Request = Omit<PlannerArgs[3], 'warFactionIds'> & {
    type: string; requestId: number; cells: PlannerArgs[2]; warFactionIds: number[];
  };
  const requests: Request[] = [];
  const actions: { type: string; actionId: number; disableAllianceSupport?: boolean }[] = [];
  let controller!: ReturnType<typeof useMultiSelectController>;
  const deps = {
    user, factions: state.factions, actionMode: 0, selectedColorId: 1, seasonPhase: 'active',
    seasonCostConfig: DEFAULT_COST_CONFIG, maxLayers: 10, stateRef: { current: state },
    buffersRef: { current: buffers }, discountDebtVersionRef: { current: 0 },
    logicWorkerRef: { current: { postMessage(msg: Request) {
      if (msg.type === 'planMultiSelect') requests.push(msg);
    } } },
    netWorkerRef: { current: { postMessage(msg: (typeof actions)[number]) {
      if (msg.type !== 'sendAction') return;
      actions.push(msg);
      const waiters = controller.batchActionWaitersRef.current;
      waiters.get(msg.actionId)?.({ kind: 'ok', ap: 49, costAp: 1 });
      waiters.delete(msg.actionId);
    } } },
    wsConnectedRef: { current: true }, boardSyncedRef: { current: true }, wsGenRef: { current: 1 },
    sentActionQueueRef: { current: [] }, nextActionIdRef: { current: 1 },
    timelapseModeRef: { current: false }, autoPaintEditActiveRef: { current: false },
    unmountedRef: { current: false }, selectedInfoRef: { current: null },
    notifyInspectListeners: vi.fn(), setSelectedCell: vi.fn(), setEyedropperActive: vi.fn(),
    setPaintPaletteOpen: vi.fn(), requestOverlayRedraw: vi.fn(), refreshFactionsNow: vi.fn(), addToast: vi.fn(),
  };
  function Host() {
    state.multiSupport = useMapPreferences().multiSupport;
    controller = useMultiSelectController(deps as unknown as UseMultiSelectControllerDeps);
    return null;
  }
  try {
    act(() => render(h(Host, {}), host));
    act(() => controller.enterMultiSelectMode());
    act(() => { controller.addMultiSelectCells([{ x: 1, y: 1 }]); });
    vi.advanceTimersByTime(200);
    const first = requests[0];
    expect(first.support?.allies[0]).toEqual(enabled ? [3] : []);
    const plan = planMultiSelectExecution(buffers.rawCells, 10, first.cells, {
      ...first, warFactionIds: new Set(first.warFactionIds),
    }, () => 1);
    act(() => { expect(controller.applyMultiSelectPlanResult(first.requestId, plan)).toBe(true); });
    await controller.runMultiSelectBatch(plan, { mode: 0, colorId: 1, approvedWarFactionIds: new Set() });
    expect(actions).toHaveLength(1);
    expect(actions[0]).toMatchObject({ x: 1, y: 1, mode: 0 });
    expect(actions[0].disableAllianceSupport).toBe(enabled ? undefined : true);
  } finally {
    render(null, host);
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('初期中核の上限変更で同盟国だけ残り枠が増えたときも一括見積もりを更新する', () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  const host = doc.body as unknown as Element;
  const requests: { initialCoreRemaining: number; allyInitialCoreRemaining: Record<number, number> }[] = [];
  const worker = {
    postMessage(msg: { type: string } & (typeof requests)[number]) {
      if (msg.type === 'planMultiSelect') requests.push(msg);
    },
  };
  const user = { faction_id: 1, ap: 20, permissions: { can_recolor: true } };
  const factions = [{ id: 1, initial_core_used: 10 }, { id: 3, initial_core_used: 5 }];
  const state = {
    user, factions, boardWidth: 10, boardHeight: 10, actionMode: 0, multiSupport: true,
    season: { phase: 'active', game_rules: { initial_core_quota: 5 } },
    diplomacy: { wars: [], alliances: [{ id: 1, members: [1, 3] }] },
  };
  const deps = {
    user, factions, actionMode: 0, seasonPhase: 'active', stateRef: { current: state },
    logicWorkerRef: { current: worker }, buffersRef: { current: null },
    timelapseModeRef: { current: false }, autoPaintEditActiveRef: { current: false },
    selectedInfoRef: { current: null }, notifyInspectListeners: vi.fn(), setSelectedCell: vi.fn(),
    setEyedropperActive: vi.fn(), setPaintPaletteOpen: vi.fn(), requestOverlayRedraw: vi.fn(),
    addToast: vi.fn(),
  };
  let controller!: ReturnType<typeof useMultiSelectController>;
  function Host() {
    controller = useMultiSelectController({
      ...deps, initialCoreQuota: state.season.game_rules.initial_core_quota,
    } as unknown as UseMultiSelectControllerDeps);
    return null;
  }
  try {
    act(() => render(h(Host, {}), host));
    act(() => controller.enterMultiSelectMode());
    act(() => { controller.addMultiSelectCells([{ x: 1, y: 1 }]); });
    vi.advanceTimersByTime(50);
    expect(requests[0]).toMatchObject({ initialCoreRemaining: 0, allyInitialCoreRemaining: { 3: 0 } });
    state.season = { ...state.season, game_rules: { initial_core_quota: 6 } };
    act(() => render(h(Host, {}), host));
    vi.advanceTimersByTime(50);
    expect(requests).toHaveLength(2);
    expect(requests[1]).toMatchObject({ initialCoreRemaining: 0, allyInitialCoreRemaining: { 3: 1 } });
  } finally {
    render(null, host);
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('ドラッグ編集中や選択解除・目標層変更の直後は旧計画で一括実行しない', () => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', { setTimeout, clearTimeout });
  const host = doc.body as unknown as Element;
  const requests: number[] = [];
  const netPosted: unknown[] = [];
  const worker = {
    postMessage(msg: { type: string; requestId: number }) {
      if (msg.type === 'planMultiSelect') requests.push(msg.requestId);
    },
  };
  const netWorker = {
    postMessage(msg: unknown) {
      netPosted.push(msg);
    },
  };
  const user = { faction_id: 1, ap: 20, permissions: { can_recolor: true } };
  const state = {
    user,
    boardWidth: 10,
    boardHeight: 10,
    actionMode: 0,
    selectedColorId: 1,
    paintColorId: null,
    season: { phase: 'active', game_rules: { max_layers: 10 } },
    diplomacy: { wars: [] },
    myWarSet: new Set<number>(),
    factions: [],
  };
  const deps = {
    user,
    actionMode: 0,
    selectedColorId: 1,
    seasonPhase: 'active',
    stateRef: { current: state },
    logicWorkerRef: { current: worker },
    netWorkerRef: { current: netWorker },
    buffersRef: { current: null },
    wsConnectedRef: { current: true },
    wsGenRef: { current: 1 },
    sentActionQueueRef: { current: [] },
    nextActionIdRef: { current: 0 },
    timelapseModeRef: { current: false },
    autoPaintEditActiveRef: { current: false },
    unmountedRef: { current: false },
    selectedInfoRef: { current: null },
    notifyInspectListeners: vi.fn(),
    setSelectedCell: vi.fn(),
    setEyedropperActive: vi.fn(),
    setPaintPaletteOpen: vi.fn(),
    requestOverlayRedraw: vi.fn(),
    refreshFactionsNow: vi.fn(),
    addToast: vi.fn(),
  };
  let controller!: ReturnType<typeof useMultiSelectController>;
  function Host() {
    controller = useMultiSelectController(deps as unknown as UseMultiSelectControllerDeps);
    return null;
  }
  try {
    act(() => render(h(Host, {}), host));
    act(() => controller.enterMultiSelectMode());
    act(() => {
      controller.addMultiSelectCells([
        { x: 1, y: 1 },
        { x: 2, y: 1 },
      ]);
    });
    vi.advanceTimersByTime(50);
    const planForTwo = {
      ...controller.multiSelectPlan!,
      executable: [
        { x: 1, y: 1, key: 11, kind: 'claim' as const, costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0, order: 0 },
        { x: 2, y: 1, key: 12, kind: 'claim' as const, costAp: 1, targetFactionId: 0, needsWarConfirm: false, colorId: null, isEnclave: false, coreDistance: 0, coreDistanceAddedAp: 0, order: 1 },
      ],
      totalCostAp: 2,
    };
    act(() => {
      controller.applyMultiSelectPlanResult(requests[0], planForTwo);
    });
    expect(controller.multiSelectPlanPendingRef.current).toBe(false);

    // 1. 矩形解除ドラッグ中は実行が拒否される
    controller.multiSelectRectDragRef.current = {
      active: true,
      pointerId: 1,
      mode: 'remove',
      startX: 1,
      startY: 1,
      curX: 1,
      curY: 1,
    };
    controller.handleRequestExecuteMultiSelect();
    expect(netPosted).toHaveLength(0);
    controller.multiSelectRectDragRef.current = null;

    // 2. 選択解除の直後（effect による再見積前）は同期的に計画が失効し、旧計画で実行できない
    controller.removeMultiSelectCells([{ x: 2, y: 1 }]);
    expect(controller.multiSelectPlanRef.current).toBeNull();
    expect(controller.multiSelectPlanPendingRef.current).toBe(true);
    controller.handleRequestExecuteMultiSelect();
    expect(netPosted).toHaveLength(0);

    // 3. 再見積完了後は実行可能になり、目標層変更の直後は再び同期的に失効する
    act(() => {
      render(h(Host, {}), host);
    });
    vi.advanceTimersByTime(50);
    expect(requests.length).toBeGreaterThanOrEqual(2);
    const reqAfterRemove = requests[requests.length - 1];
    const planForOne = {
      ...planForTwo,
      executable: [planForTwo.executable[0]],
      totalCostAp: 1,
    };
    act(() => {
      controller.applyMultiSelectPlanResult(reqAfterRemove, planForOne);
    });
    expect(controller.multiSelectPlanPendingRef.current).toBe(false);

    controller.setMultiSelectTargetLayers(3);
    expect(controller.multiSelectPlanRef.current).toBeNull();
    expect(controller.multiSelectPlanPendingRef.current).toBe(true);
    controller.handleRequestExecuteMultiSelect();
    expect(netPosted).toHaveLength(0);
  } finally {
    render(null, host);
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

describe('applyBatchDiscountDebtUpdate', () => {
  it('WS とプロフィールを同一経路で統合し、再接続後の同値再適用・古いプロフィールの無視・ゼロ確定通知・文脈不一致拒否を行う', () => {
    const ctx = { userId: 10, factionId: 2, seasonId: 5 };
    let state: BatchDiscountDebtState = { debtX100: 0, expiresAtMs: 0, known: false };
    let ver = 0;

    // 1. 初回プロフィール取得: debt=0, ttl=0 を確定反映
    const r1 = applyBatchDiscountDebtUpdate(state, ver, ctx, 0, 0, 1_000, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 3,
      versionAtStart: ver,
    });
    expect(r1.applied).toBe(true);
    expect(r1.nextState).toMatchObject({ debtX100: 0, expiresAtMs: 0, known: true, mapGeneration: 3 });
    state = r1.nextState;
    ver = r1.nextVersion;

    // 2. プロフィール取得開始 (verAtStart=ver) の飛行中に WS で残高 40 が届く
    const staleProfileVerAtStart = ver;
    const r2 = applyBatchDiscountDebtUpdate(state, ver, ctx, 40, 60_000, 2_000, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 3,
    });
    expect(r2.applied).toBe(true);
    expect(r2.nextState).toMatchObject({ debtX100: 40, expiresAtMs: 62_000, known: true });
    state = r2.nextState;
    ver = r2.nextVersion;

    // 3. 飛行中だった古いプロフィール応答 (debt=0) が遅れて到着 → 最新 WS 状態・期限を上書きしない
    const r3 = applyBatchDiscountDebtUpdate(state, ver, ctx, 0, 0, 2_500, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 3,
      versionAtStart: staleProfileVerAtStart,
    });
    expect(r3.applied).toBe(false);
    expect(r3.nextState).toBe(state);

    // 4. 再接続後に新たに取得したプロフィールが前回初回と同じ 0/0 を返す → 同値でも再適用され残高が 0 に戻る
    const r4 = applyBatchDiscountDebtUpdate(state, ver, ctx, 0, 0, 70_000, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 3,
      versionAtStart: ver,
    });
    expect(r4.applied).toBe(true);
    expect(r4.nextState).toMatchObject({ debtX100: 0, expiresAtMs: 0, known: true });
    state = r4.nextState;
    ver = r4.nextVersion;

    // 5. アカウント・勢力・シーズン・旧盤面世代の不一致は拒否する
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctx, 30, 50_000, 71_000, {
        source: 'ws',
        userId: 99,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 3,
      }).applied
    ).toBe(false);
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctx, 30, 50_000, 71_000, {
        source: 'ws',
        userId: 10,
        factionId: 7,
        seasonId: 5,
        mapGeneration: 3,
      }).applied
    ).toBe(false);
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctx, 30, 50_000, 71_000, {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 4,
        mapGeneration: 3,
      }).applied
    ).toBe(false);
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctx, 30, 50_000, 71_000, {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 2,
      }).applied
    ).toBe(false);

    // 6. バッチ終了直後 (known=false) に WS から残高 0 が届くと概算が解消され確定値 0 になる
    state = { ...state, known: false };
    ver += 1;
    const r6 = applyBatchDiscountDebtUpdate(state, ver, ctx, 0, 0, 72_000, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 3,
    });
    expect(r6.applied).toBe(true);
    expect(r6.nextState).toMatchObject({ debtX100: 0, expiresAtMs: 0, known: true });
  });

  it('サーバー再起動で同シーズンの盤面世代が 1 → 0 に戻っても再接続リセット後の /me・WS を受理し旧接続の遅延応答は拒否する', () => {
    const ctxConn1 = { userId: 10, factionId: 2, seasonId: 5, wsGen: 1 };
    let state: BatchDiscountDebtState = { debtX100: 0, expiresAtMs: 0, known: false };
    let ver = 0;

    // 1. サーバー再起動前（mapGeneration=1, wsGen=1）で残高 40 を受理
    const beforeRestart = applyBatchDiscountDebtUpdate(state, ver, ctxConn1, 40, 60_000, 1_000, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      wsGen: 1,
    });
    expect(beforeRestart.applied).toBe(true);
    state = beforeRestart.nextState;
    ver = beforeRestart.nextVersion;
    const oldInFlightMeVer = ver;

    // 2. サーバー再起動で切断 → リセット（mapGeneration 破棄 + version 進行）
    state = { debtX100: 0, expiresAtMs: 0, known: false };
    ver += 1;

    // 3. 再接続（wsGen=2）後に旧接続の遅延 /me と旧 wsGen=1 の WS 通知が届いても拒否する
    const ctxConn2 = { userId: 10, factionId: 2, seasonId: 5, wsGen: 2 };
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctxConn2, 40, 50_000, 2_000, {
        source: 'profile',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        versionAtStart: oldInFlightMeVer,
      }).applied
    ).toBe(false);
    expect(
      applyBatchDiscountDebtUpdate(state, ver, ctxConn2, 40, 50_000, 2_000, {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 1,
      }).applied
    ).toBe(false);

    // 4. 再接続後に取得した新しい /me（同シーズンで mapGeneration=0）を受理する
    const newMe = applyBatchDiscountDebtUpdate(state, ver, ctxConn2, 0, 0, 2_500, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 0,
      versionAtStart: ver,
    });
    expect(newMe.applied).toBe(true);
    expect(newMe.nextState).toMatchObject({ debtX100: 0, known: true, mapGeneration: 0 });
    state = newMe.nextState;
    ver = newMe.nextVersion;

    // 5. 再接続後の新 WS（wsGen=2, mapGeneration=0）も受理する
    const newWs = applyBatchDiscountDebtUpdate(state, ver, ctxConn2, 25, 60_000, 3_000, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 0,
      wsGen: 2,
    });
    expect(newWs.applied).toBe(true);
    expect(newWs.nextState).toMatchObject({ debtX100: 25, known: true, mapGeneration: 0 });
  });

  it('ユーザー未確定中のフェーズ変化と初回接続確立をまたいでも遅延した初回 /me と再起動後世代 0 を受理する', () => {
    const fakeDoc = new FakeDocument();
    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      localStorage: { getItem: () => null, setItem: () => {} },
    });
    const host = fakeDoc.createElement('div') as unknown as HTMLElement;
    const discountDebtVersionRef = { current: 0 };
    const wsGenRef = { current: 1 };
    const stateRef = {
      current: {
        boardWidth: 10,
        boardHeight: 10,
        user: null as { id: number; faction_id: number; ap: number; max_ap: number; permissions: { can_recolor: boolean } } | null,
        factions: [],
        diplomacy: { wars: [], alliances: [], campaigns: [], truces: [] },
        myWarSet: new Set<number>(),
        season: { season_id: 5, phase: 'preparation', cost_config: {}, game_rules: { max_layers: 10 } },
        actionMode: 0,
        selectedColorId: 1,
        paintColorId: null,
      },
    };
    let currentUser = stateRef.current.user;
    let currentPhase: 'preparation' | 'active' = 'preparation';
    let controller!: ReturnType<typeof useMultiSelectController>;
    function Host() {
      controller = useMultiSelectController({
        buffersRef: { current: null },
        logicWorkerRef: { current: null },
        netWorkerRef: { current: null },
        discountDebtVersionRef,
        stateRef: stateRef as unknown as UseMultiSelectControllerDeps['stateRef'],
        wsConnectedRef: { current: false },
        wsGenRef,
        sentActionQueueRef: { current: [] },
        nextActionIdRef: { current: 0 },
        timelapseModeRef: { current: false },
        autoPaintEditActiveRef: { current: false },
        unmountedRef: { current: false },
        selectedInfoRef: { current: null },
        addToast: vi.fn(),
        notifyInspectListeners: vi.fn(),
        requestOverlayRedraw: vi.fn(),
        resetAutoPaintEditSession: vi.fn(),
        refreshFactionsNow: vi.fn(),
        setModal: vi.fn(),
        setSelectedCell: vi.fn(),
        setPaintPaletteOpen: vi.fn(),
        setEyedropperActive: vi.fn(),
        actionMode: 0,
        selectedColorId: 1,
        user: currentUser as unknown as UseMultiSelectControllerDeps['user'],
        factions: [],
        diplomacyWars: [],
        diplomacyAlliances: [],
        campaigns: [],
        diplomacyTruces: [],
        seasonPhase: currentPhase,
        seasonCostConfig: undefined,
        maxLayers: 10,
        oldCoreTtlTicks: undefined,
        encirclementCaptureTicks: 12,
        initialCoreQuota: undefined,
        timelapseMode: false,
      });
      return null;
    }

    try {
      // 1. 初回 /me 開始（user=null, versionAtStart=0）
      act(() => {
        render(h(Host, {}), host);
      });
      const initialMeVerAtStart = discountDebtVersionRef.current;

      // 2. ユーザー未確定中にフェーズが preparation → active へ変化しても version は進まない
      currentPhase = 'active';
      stateRef.current.season.phase = 'active';
      act(() => {
        render(h(Host, {}), host);
      });
      expect(discountDebtVersionRef.current).toBe(initialMeVerAtStart);

      // 3. 初回接続確立を1回だけ実行（preserveDebt: true）→ version は進まない
      controller.resetBatchDiscountDebtRef.current({ preserveDebt: true });
      expect(discountDebtVersionRef.current).toBe(initialMeVerAtStart);

      // 4. 接続前に開始した旧世代 1 相当の遅延初回 /me が接続後に後着する
      //    （接続前開始のため mapGeneration を確定させずにプロフィールと残高を初期化）
      currentUser = { id: 10, faction_id: 2, ap: 50, max_ap: 100, permissions: { can_recolor: true } };
      stateRef.current.user = currentUser;
      act(() => {
        render(h(Host, {}), host);
      });
      controller.updateBatchDiscountDebtRef.current(40, 60_000, {
        source: 'profile',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        versionAtStart: initialMeVerAtStart,
      });
      const verAfterInitialMe = discountDebtVersionRef.current;
      expect(verAfterInitialMe).toBe(initialMeVerAtStart + 1);

      // 5. 追加リセットなしのまま、接続後に再取得した新世代 0 の /me と WS をそのまま受理できる
      controller.updateBatchDiscountDebtRef.current(0, 0, {
        source: 'profile',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 0,
        versionAtStart: verAfterInitialMe,
      });
      expect(discountDebtVersionRef.current).toBe(verAfterInitialMe + 1);
      controller.updateBatchDiscountDebtRef.current(30, 50_000, {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 0,
        wsGen: 1,
      });
      expect(discountDebtVersionRef.current).toBe(verAfterInitialMe + 2);
    } finally {
      render(null, host);
      vi.unstubAllGlobals();
    }
  });

  it('別タブ残高更新とACKがどちらの順で届いても最新残高が残り、別バッチ通知では終了待ちが解除されない', () => {
    const ctx = { userId: 10, factionId: 2, seasonId: 5, wsGen: 3 };
    const waitingState: BatchDiscountDebtState = {
      debtX100: 20,
      expiresAtMs: 50_000,
      known: false,
      pendingBatchEnd: { wsGen: 3, batchId: 12 },
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
    };
    const ver = 7;

    // 順序A: 別タブの新しい全タブ通知(debtVersion=3, batchIdなし)が先着 → 残高は最新(15)を保持しつつ終了待ち(known=false)は継続
    const otherTabFirst = applyBatchDiscountDebtUpdate(waitingState, ver, ctx, 15, 58_000, 1_000, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      wsGen: 3,
      debtVersion: 3,
    });
    expect(otherTabFirst.applied).toBe(true);
    expect(otherTabFirst.nextState.known).toBe(false);
    expect(otherTabFirst.nextState.pendingBatchEnd).toEqual({ wsGen: 3, batchId: 12 });
    expect(otherTabFirst.nextState.debtX100).toBe(15);
    expect(otherTabFirst.nextState.debtVersion).toBe(3);

    // 続けて別バッチ(batchId=11)や別接続(wsGen=2)の通知が来ても終了待ちは解除されない
    const prevBatch = applyBatchDiscountDebtUpdate(
      otherTabFirst.nextState,
      otherTabFirst.nextVersion,
      ctx,
      30,
      60_000,
      1_100,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        batchId: 11,
        debtVersion: 2,
      }
    );
    expect(prevBatch.applied).toBe(false);
    expect(prevBatch.nextState.known).toBe(false);
    expect(prevBatch.nextState.debtX100).toBe(15);

    const staleConn = applyBatchDiscountDebtUpdate(
      otherTabFirst.nextState,
      otherTabFirst.nextVersion,
      ctx,
      30,
      60_000,
      1_150,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 2,
        batchId: 12,
        debtVersion: 4,
      }
    );
    expect(staleConn.applied).toBe(false);
    expect(staleConn.nextState.known).toBe(false);

    // その後、古い debtVersion=2 を持つ送信元 ACK(batchId=12) が後着 → 残高(15, v3)は上書きせず、終了待ちだけ解除される
    const olderAckSecond = applyBatchDiscountDebtUpdate(
      otherTabFirst.nextState,
      otherTabFirst.nextVersion,
      ctx,
      40,
      60_000,
      1_200,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        batchId: 12,
        debtVersion: 2,
      }
    );
    expect(olderAckSecond.applied).toBe(true);
    expect(olderAckSecond.nextState.known).toBe(true);
    expect(olderAckSecond.nextState.pendingBatchEnd).toBeNull();
    expect(olderAckSecond.nextState.debtX100).toBe(15);
    expect(olderAckSecond.nextState.debtVersion).toBe(3);

    // 順序B: 送信元 ACK(batchId=12, debtVersion=2) が先着し、別タブの新しい通知(debtVersion=3)が後着 → 最終的に最新残高(15, v3)が残る
    const ackFirst = applyBatchDiscountDebtUpdate(waitingState, ver, ctx, 40, 60_000, 1_300, {
      source: 'ws',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      wsGen: 3,
      batchId: 12,
      debtVersion: 2,
    });
    expect(ackFirst.applied).toBe(true);
    expect(ackFirst.nextState.known).toBe(true);
    expect(ackFirst.nextState.pendingBatchEnd).toBeNull();
    expect(ackFirst.nextState.debtX100).toBe(40);
    expect(ackFirst.nextState.debtVersion).toBe(2);

    const otherTabSecond = applyBatchDiscountDebtUpdate(
      ackFirst.nextState,
      ackFirst.nextVersion,
      ctx,
      15,
      58_000,
      1_400,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        debtVersion: 3,
      }
    );
    expect(otherTabSecond.applied).toBe(true);
    expect(otherTabSecond.nextState.known).toBe(true);
    expect(otherTabSecond.nextState.debtX100).toBe(15);
    expect(otherTabSecond.nextState.debtVersion).toBe(3);

    // 古い版(debtVersion=2)の後着通知では最新残高(15, v3)を上書きしない
    const staleAfterConfirmed = applyBatchDiscountDebtUpdate(
      otherTabSecond.nextState,
      otherTabSecond.nextVersion,
      ctx,
      40,
      60_000,
      1_500,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        debtVersion: 2,
      }
    );
    expect(staleAfterConfirmed.applied).toBe(false);
    expect(staleAfterConfirmed.nextState.debtX100).toBe(15);
    expect(staleAfterConfirmed.nextState.debtVersion).toBe(3);
  });

  it('終了未処理のまま/meが旧残高を返しても確定扱いせず、確定確認後の/meでのみ概算を解除する', () => {
    const ctx = { userId: 10, factionId: 2, seasonId: 5, wsGen: 3 };
    const waitingState: BatchDiscountDebtState = {
      debtX100: 20,
      expiresAtMs: 50_000,
      known: false,
      pendingBatchEnd: { wsGen: 3, batchId: 12, versionAtEnd: 7 },
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
    };
    const ver = 7;

    // 1. activeBatchIds なしの通常 /me では終了確定しない（概算 known: false のまま）
    const plainMe = applyBatchDiscountDebtUpdate(waitingState, ver, ctx, 20, 48_000, 1_000, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
      versionAtStart: ver,
    });
    expect(plainMe.nextState.known).toBe(false);
    expect(plainMe.nextState.pendingBatchEnd).toEqual({ wsGen: 3, batchId: 12, versionAtEnd: 7 });

    // 2. サーバー側でバッチ12が未終了（activeBatches=[[101, 12]]）のまま旧残高を返した /me でも確定しない
    const stillActiveMe = applyBatchDiscountDebtUpdate(waitingState, ver, ctx, 20, 47_000, 1_500, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
      activeBatches: [[101, 12]],
      versionAtStart: ver,
    });
    expect(stillActiveMe.nextState.known).toBe(false);
    expect(stillActiveMe.nextState.pendingBatchEnd).toEqual({ wsGen: 3, batchId: 12, versionAtEnd: 7 });

    // 3. サーバー側でバッチ12が終了確定（activeBatches=[]）した /me を受け取ると確定する
    const settledMe = applyBatchDiscountDebtUpdate(waitingState, ver, ctx, 45, 59_000, 2_500, {
      source: 'profile',
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 2,
      activeBatches: [],
      versionAtStart: ver,
    });
    expect(settledMe.applied).toBe(true);
    expect(settledMe.nextState.known).toBe(true);
    expect(settledMe.nextState.pendingBatchEnd).toBeNull();
    expect(settledMe.nextState.debtX100).toBe(45);
    expect(settledMe.nextState.debtVersion).toBe(2);
  });

  it('2タブで同じバッチ番号を使い片方だけ終了・送信元ACKなしでも、接続識別子で終了済みの側だけ確定できる', () => {
    const ctx = { userId: 10, factionId: 2, seasonId: 5, wsGen: 1 };
    const tabAWaiting: BatchDiscountDebtState = {
      debtX100: 10,
      expiresAtMs: 50_000,
      known: false,
      pendingBatchEnd: { wsGen: 1, batchId: 1, wsConnId: 101, versionAtEnd: 5 },
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
    };
    const tabBWaiting: BatchDiscountDebtState = {
      debtX100: 10,
      expiresAtMs: 50_000,
      known: false,
      pendingBatchEnd: { wsGen: 1, batchId: 1, wsConnId: 102, versionAtEnd: 5 },
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 1,
    };
    // タブA(conn_id=101)の batch_id=1 だけ終了し、タブB(conn_id=102)の batch_id=1 は未終了のまま /me が返る
    const meMeta = {
      source: 'profile' as const,
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 2,
      activeBatches: [[102, 1]] as const,
      versionAtStart: 5,
    };
    const resA = applyBatchDiscountDebtUpdate(tabAWaiting, 5, ctx, 30, 58_000, 2_000, meMeta);
    expect(resA.applied).toBe(true);
    expect(resA.nextState.known).toBe(true);
    expect(resA.nextState.pendingBatchEnd).toBeNull();
    expect(resA.nextState.debtX100).toBe(30);

    const resB = applyBatchDiscountDebtUpdate(tabBWaiting, 5, ctx, 30, 58_000, 2_000, meMeta);
    expect(resB.nextState.known).toBe(false);
    expect(resB.nextState.pendingBatchEnd).toEqual({
      wsGen: 1,
      batchId: 1,
      wsConnId: 102,
      versionAtEnd: 5,
    });
  });

  it('期限切れ後に同じ版の古い残高を受け取っても復活させず、同版ACKの終了確認だけは独立して反映する', () => {
    const ctx = { userId: 10, factionId: 2, seasonId: 5, wsGen: 3 };
    // ローカル期限切れタイマー発火後: debtX100=0, expiresAtMs=0, debtVersion=5 のまま終了確認待ち
    const expiredWaiting: BatchDiscountDebtState = {
      debtX100: 0,
      expiresAtMs: 0,
      known: false,
      pendingBatchEnd: { wsGen: 3, batchId: 20, wsConnId: 101, versionAtEnd: 8 },
      userId: 10,
      factionId: 2,
      seasonId: 5,
      mapGeneration: 1,
      debtVersion: 5,
    };

    // 1. 期限切れ後に同版(debtVersion=5)の遅延ブロードキャスト(debt=40, ttl=10_000)が届いても復活しない
    const delayedSameVerBroadcast = applyBatchDiscountDebtUpdate(
      expiredWaiting,
      8,
      ctx,
      40,
      10_000,
      70_000,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        debtVersion: 5,
      }
    );
    expect(delayedSameVerBroadcast.applied).toBe(false);
    expect(delayedSameVerBroadcast.nextState.debtX100).toBe(0);
    expect(delayedSameVerBroadcast.nextState.expiresAtMs).toBe(0);
    expect(delayedSameVerBroadcast.nextState.known).toBe(false);

    // 2. 期限切れ後に同版(debtVersion=5)の送信元ACK(batchId=20)が届いた場合:
    //    残高・期限は 0 のまま復活させず、終了確認(known=true, pendingBatchEnd=null)だけを反映する
    const delayedSameVerAck = applyBatchDiscountDebtUpdate(
      expiredWaiting,
      8,
      ctx,
      40,
      10_000,
      70_500,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        batchId: 20,
        debtVersion: 5,
      }
    );
    expect(delayedSameVerAck.applied).toBe(true);
    expect(delayedSameVerAck.nextState.debtX100).toBe(0);
    expect(delayedSameVerAck.nextState.expiresAtMs).toBe(0);
    expect(delayedSameVerAck.nextState.debtVersion).toBe(5);
    expect(delayedSameVerAck.nextState.known).toBe(true);
    expect(delayedSameVerAck.nextState.pendingBatchEnd).toBeNull();

    // 3. 新しい版(debtVersion=6)であれば通常どおり新しい残高・期限を受理する
    const newerVer = applyBatchDiscountDebtUpdate(
      delayedSameVerAck.nextState,
      delayedSameVerAck.nextVersion,
      ctx,
      25,
      60_000,
      71_000,
      {
        source: 'ws',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        wsGen: 3,
        debtVersion: 6,
      }
    );
    expect(newerVer.applied).toBe(true);
    expect(newerVer.nextState.debtX100).toBe(25);
    expect(newerVer.nextState.expiresAtMs).toBe(131_000);
    expect(newerVer.nextState.debtVersion).toBe(6);
  });

  it('BatchEnd 送信失敗時の初回回復取得が一時失敗しても接続・バッチ単位の上限まで再試行して回復する', async () => {
    vi.useFakeTimers();
    const fakeDoc = new FakeDocument();
    vi.stubGlobal('document', fakeDoc);
    vi.stubGlobal('window', {
      setTimeout: globalThis.setTimeout.bind(globalThis),
      clearTimeout: globalThis.clearTimeout.bind(globalThis),
      localStorage: { getItem: () => null, setItem: () => {} },
    });
    const host = fakeDoc.createElement('div') as unknown as HTMLElement;
    const discountDebtVersionRef = { current: 0 };
    const wsGenRef = { current: 2 };
    const user = { id: 10, faction_id: 2, ap: 50, max_ap: 100, permissions: { can_recolor: true } };
    const stateRef = {
      current: {
        boardWidth: 10,
        boardHeight: 10,
        user,
        factions: [],
        diplomacy: { wars: [], alliances: [], campaigns: [], truces: [] },
        myWarSet: new Set<number>(),
        season: {
          season_id: 5,
          phase: 'active',
          cost_config: DEFAULT_COST_CONFIG,
          game_rules: { max_layers: 10 },
        },
        actionMode: 0,
        selectedColorId: 1,
        paintColorId: null,
      },
    };
    let attempt = 0;
    const refreshUserOnly = vi.fn(async () => {
      attempt += 1;
      if (attempt === 1) {
        // 初回は一時失敗（ネットワーク障害や503相当）
        return null;
      }
      if (attempt === 2) {
        // 2回目はサーバー側でまだ未終了
        controller.updateBatchDiscountDebtRef.current(20, 50_000, {
          source: 'profile',
          userId: 10,
          factionId: 2,
          seasonId: 5,
          mapGeneration: 1,
          debtVersion: 1,
          activeBatches: [[101, 1]],
          versionAtStart: discountDebtVersionRef.current,
        });
        return user as unknown as UserProfile;
      }
      // 3回目で終了確定を確認
      controller.updateBatchDiscountDebtRef.current(35, 58_000, {
        source: 'profile',
        userId: 10,
        factionId: 2,
        seasonId: 5,
        mapGeneration: 1,
        debtVersion: 2,
        activeBatches: [],
        versionAtStart: discountDebtVersionRef.current,
      });
      return user as unknown as UserProfile;
    });
    const buf = createBoardBuffers(10, 10);
    setBoardCell(buf.rawCells, 10, 0, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    setBoardCell(buf.rawCells, 10, 1, 1, { terrain: 1, factionId: 0, layers: 0 });
    let lastBatchId = 0;
    const netWorker = {
      postMessage: vi.fn((msg: { type: string; actionId?: number; batchId?: number }) => {
        if (msg.type === 'sendAction' && msg.actionId !== undefined) {
          lastBatchId = msg.batchId ?? 0;
          const waiter = controller.batchActionWaitersRef.current.get(msg.actionId);
          controller.batchActionWaitersRef.current.delete(msg.actionId);
          queueMicrotask(() => waiter?.({ kind: 'ok', ap: 49, costAp: 1 }));
        }
      }),
    };
    let lastPlanReqId = 0;
    const logicWorker = {
      postMessage: vi.fn((msg: { type?: string; requestId?: number }) => {
        if (msg.type === 'planMultiSelect' && typeof msg.requestId === 'number') {
          lastPlanReqId = msg.requestId;
        }
      }),
    };
    const deps = {
      buffersRef: { current: buf },
      logicWorkerRef: { current: logicWorker as unknown as Worker },
      netWorkerRef: { current: netWorker as unknown as Worker },
      discountDebtVersionRef,
      refreshUserOnlyRef: { current: refreshUserOnly },
      stateRef: stateRef as unknown as Parameters<typeof useMultiSelectController>[0]['stateRef'],
      wsConnectedRef: { current: true },
      boardSyncedRef: { current: true },
      wsGenRef,
      sentActionQueueRef: { current: [] },
      nextActionIdRef: { current: 1 },
      timelapseModeRef: { current: false },
      autoPaintEditActiveRef: { current: false },
      unmountedRef: { current: false },
      selectedInfoRef: { current: null },
      addToast: () => {},
      notifyInspectListeners: () => {},
      requestOverlayRedraw: () => {},
      resetAutoPaintEditSession: () => {},
      refreshFactionsNow: () => {},
      setModal: () => {},
      setSelectedCell: () => {},
      setPaintPaletteOpen: () => {},
      setEyedropperActive: () => {},
      actionMode: 0 as const,
      selectedColorId: 1,
      user: user as unknown as Parameters<typeof useMultiSelectController>[0]['user'],
      factions: [],
      diplomacyWars: [],
      diplomacyTruces: [],
      seasonPhase: 'active' as const,
      seasonCostConfig: DEFAULT_COST_CONFIG,
      maxLayers: 10,
      oldCoreTtlTicks: undefined,
      encirclementCaptureTicks: undefined,
      initialCoreQuota: undefined,
      timelapseMode: false,
    };
    let controller!: ReturnType<typeof useMultiSelectController>;
    function Host() {
      controller = useMultiSelectController(deps as unknown as UseMultiSelectControllerDeps);
      return null;
    }
    try {
      act(() => {
        render(h(Host, {}), host);
      });
      const plan = {
        mode: 0 as const,
        targetLayers: null,
        totalCostAp: 1,
        insufficientAp: false,
        counts: { claim: 1, reinforce: 0, capture: 0, recolor: 0 },
        executable: [
          {
            x: 1,
            y: 1,
            key: 11,
            kind: 'claim',
            colorId: 1,
            costAp: 1,
            targetFactionId: 0,
            needsWarConfirm: false,
            isEnclave: false,
            coreDistance: 1,
            coreDistanceAddedAp: 0,
            order: 0,
          },
        ],
        skipped: [],
        alreadySatisfied: [],
        warTargets: [],
        enclaveCount: 0,
        coreDistancePenaltyCount: 0,
        reorderedForAdjacency: false,
      };
      const preparePlan = async () => {
        act(() => {
          controller.enterMultiSelectMode();
        });
        act(() => {
          controller.addMultiSelectCells([{ x: 1, y: 1, colorId: 1 }]);
        });
        await vi.advanceTimersByTimeAsync(200);
        act(() => {
          controller.applyMultiSelectPlanResult(
            lastPlanReqId,
            plan as unknown as Parameters<typeof controller.applyMultiSelectPlanResult>[1]
          );
        });
      };
      await preparePlan();
      const runOpts = { mode: 0 as const, colorId: 1, approvedWarFactionIds: new Set<number>() };
      await controller.runMultiSelectBatch(
        plan as unknown as Parameters<typeof controller.runMultiSelectBatch>[0],
        runOpts
      );
      expect(lastBatchId).toBeGreaterThan(0);

      // batchEndSendFailed により即時照合開始:
      // 1回目(0ms)一時失敗 → 2回目(2.5s)未終了 → サーバー15秒無操作終了より前(14s時点)では試行を使い切らない
      controller.onBatchEndSendFailedRef.current(lastBatchId, 2);
      await vi.advanceTimersByTimeAsync(0);
      expect(refreshUserOnly).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(2_600);
      expect(refreshUserOnly).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(11_400); // 経過 14.0s（15s 無操作終了より前）
      expect(refreshUserOnly).toHaveBeenCalledTimes(2);
      // サーバーの 15 秒無操作終了後（16s 経過）に 3 回目の照合が走り確定して停止する
      await vi.advanceTimersByTimeAsync(2_500); // 経過 16.5s
      expect(refreshUserOnly).toHaveBeenCalledTimes(3);
      // 確定後は追加の再試行が走らない
      await vi.advanceTimersByTimeAsync(20_000);
      expect(refreshUserOnly).toHaveBeenCalledTimes(3);

      // 全試行が失敗し続ける場合は 15 秒終了後フェーズを含め上限回数で停止する
      refreshUserOnly.mockReset();
      refreshUserOnly.mockResolvedValue(null);
      await preparePlan();
      await controller.runMultiSelectBatch(
        plan as unknown as Parameters<typeof controller.runMultiSelectBatch>[0],
        runOpts
      );
      controller.onBatchEndSendFailedRef.current(lastBatchId, 2);
      await vi.advanceTimersByTimeAsync(30_000);
      expect(refreshUserOnly).toHaveBeenCalledTimes(BATCH_END_RECOVERY_MAX_ATTEMPTS);
    } finally {
      render(null, host);
      vi.unstubAllGlobals();
      vi.useRealTimers();
    }
  });
});

it('同盟国3の取得で終わる割引なしの一括操作は所属勢力1への終了確認だけで確定する', () => {
  const actor = { userId: 1, factionId: 1, seasonId: 1, wsGen: 3 };
  const waiting: BatchDiscountDebtState = {
    ...actor, debtX100: 0, expiresAtMs: 0, known: false,
    pendingBatchEnd: { wsGen: 3, batchId: 42 },
  };
  const ack = (factionId: number) => applyBatchDiscountDebtUpdate(waiting, 0, actor, 0, 0, 1000, {
    ...actor, source: 'ws', factionId, batchId: 42, debtVersion: 0,
  });
  expect(ack(3).applied).toBe(false);
  const accepted = ack(1);
  expect(accepted.applied).toBe(true);
  expect(accepted.nextState).toMatchObject({ known: true, pendingBatchEnd: null, debtX100: 0 });
});

it('独立で勢力がAからBに変わった後、旧確認(A)からの一括開戦は送信せず、Bで再確認した操作だけ送信する', async () => {
  vi.stubGlobal('window', globalThis);
  const { sameBatchWarActor } = await import('./multiSelect/types');
  const { executeMultiSelectBatch } = await import('./multiSelect/batchRunner');
  const sent: unknown[] = [];
  const setPendingBatchWar = vi.fn();
  const addToast = vi.fn();

  const userA = {
    id: 10,
    logout_id: 'sess-1',
    faction_id: 1,
    ap: 100,
    permissions: { can_declare_war: true, can_recolor: true },
  } as never;
  const userB = {
    id: 10,
    logout_id: 'sess-1',
    faction_id: 2,
    ap: 100,
    permissions: { can_declare_war: true, can_recolor: true },
  } as never;

  const actorA = { userId: 10, logoutId: 'sess-1', factionId: 1 };
  const actorB = { userId: 10, logoutId: 'sess-1', factionId: 2 };
  expect(sameBatchWarActor(actorA, userA)).toBe(true);
  expect(sameBatchWarActor(actorA, userB)).toBe(false);
  expect(sameBatchWarActor(actorB, userB)).toBe(true);

  const stateRef = {
    current: {
      boardWidth: 8,
      boardHeight: 8,
      user: userB,
      factions: [
        { id: 1, color_id: 1, territory_count: 1, core_count: 1 },
        { id: 2, color_id: 2, territory_count: 1, core_count: 1 },
        { id: 3, color_id: 3, territory_count: 1, core_count: 1 },
      ],
      diplomacy: { wars: [], truces: [], alliances: [], ceasefire_proposals: [], cession_proposals: [] },
      myWarSet: new Set<number>(),
      season: { phase: 'active', season_id: 1, cost_config: DEFAULT_COST_CONFIG, game_rules: { max_layers: 5 } },
      actionMode: 0,
      selectedColorId: 2,
      paintColorId: 2,
    },
  };
  const plan = {
    mode: 0 as const,
    executable: [
      {
        x: 1,
        y: 1,
        key: 9,
        kind: 'capture',
        colorId: 2,
        costAp: 1,
        targetFactionId: 3,
        needsWarConfirm: true,
        isEnclave: false,
        coreDistance: 1,
        coreDistanceAddedAp: 0,
        order: 0,
      },
    ],
    skipped: [],
    warTargets: [{ factionId: 3, count: 1 }],
    totalCostAp: 1,
    totalActionCount: 1,
    insufficientAp: false,
    enclaveCount: 0,
    coreDistancePenaltyCount: 0,
    counts: { claim: 0, reinforce: 0, capture: 1, recolor: 0 },
    targetLayers: null,
  };
  const rawCells = new Uint8Array(8 * 8 * CELL_BYTES);
  setBoardCell(rawCells, 8, 0, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true }); // B の隣接自領
  setBoardCell(rawCells, 8, 1, 1, { terrain: 1, factionId: 3, layers: 1, isCore: false }); // C の敵領
  const buffers = {
    boardWidth: 8,
    boardHeight: 8,
    ctrl: new Int32Array(4),
    rawCells,
    terrainRev: new Int32Array([1]),
    sab: null,
  };
  const ctx = {
    buffersRef: { current: buffers },
    netWorkerRef: { current: { postMessage: (msg: unknown) => sent.push(msg) } as unknown as Worker },
    stateRef,
    wsConnectedRef: { current: true },
    boardSyncedRef: { current: true },
    wsGenRef: { current: 1 },
    sentActionQueueRef: { current: [] },
    nextActionIdRef: { current: 0 },
    nextBatchIdRef: { current: 0 },
    batchActionWaitersRef: { current: new Map() },
    multiSelectActiveRef: { current: true },
    multiSelectRunningRef: { current: false },
    multiSelectCurrentCellRef: { current: null },
    multiSelectCancelRef: { current: false },
    multiSelectCancelWakeRef: { current: null },
    setMultiSelectRunning: vi.fn(),
    setMultiSelectProgress: vi.fn(),
    setPendingBatchWar,
    removeMultiSelectCells: vi.fn(),
    requestOverlayRedraw: vi.fn(),
    scheduleMultiSelectPlan: vi.fn(),
    addToast,
    timelapseModeRef: { current: false },
    unmountedRef: { current: false },
  };

  // A で開いた旧確認を B の状態で確定しても送信数は 0
  await executeMultiSelectBatch(ctx as never, plan as never, {
    mode: 0,
    colorId: 2,
    approvedWarFactionIds: new Set([3]),
    expectedActor: actorA,
  });
  expect(sent).toHaveLength(0);
  expect(setPendingBatchWar).toHaveBeenCalledWith(null);

  // B で明示的に確認し直した操作だけ送信へ進む
  const batchPromise = executeMultiSelectBatch(ctx as never, plan as never, {
    mode: 0,
    colorId: 2,
    approvedWarFactionIds: new Set([3]),
    expectedActor: actorB,
  });
  expect(addToast.mock.calls.slice(1)).toEqual([]);
  expect(sent.length).toBe(1);
  // 実行中の waiter を即座にエラー完了させてテストを終了させる
  const waiter = Array.from(ctx.batchActionWaitersRef.current.values())[0] as
    | ((o: { kind: string; message: string }) => void)
    | undefined;
  waiter?.({ kind: 'error', message: 'test done' });
  await batchPromise;
});

it.each(['海', '上限到達後の陸'])('%s から移動せずピンチしても確定済みの見積を保持する', target => {
  withLargeBoard(false, ({ current, buffers, pointer, requests }) => {
    if (target !== '海') {
      for (let k = 0; k <= 100_000; k++) buffers.rawCells[k * CELL_BYTES] = 1;
      const cells = Array.from({ length: 100_000 }, (_, k) => ({ x: k % 1000, y: Math.floor(k / 1000) }));
      act(() => { current().addMultiSelectCells(cells); });
      vi.runAllTimers();
      act(() => {
        expect(current().applyMultiSelectPlanResult(requests.at(-1)!, current().multiSelectPlan!)).toBe(true);
      });
      expect(current().multiSelectCells.size).toBe(100_000);
    }
    const plan = current().multiSelectPlanRef.current;
    const generation = current().multiSelectSelectionGenRef.current;
    const count = requests.length;
    pointer.multiSelectToolRef.current = 'cell';
    const touch = { pointerId: 1, pointerType: 'touch', clientX: 0, clientY: 100 } as PointerEvent;
    act(() => {
      expect(handleMultiSelectPointerDown(pointer, touch, false)).toBe(true);
      interruptMultiSelectForPinch(pointer);
    });
    vi.runAllTimers();
    expect(current().multiSelectCellStrokeRef.current).toBeNull();
    expect(current().multiSelectPlanPending).toBe(false);
    expect(current().multiSelectPlanRef.current).toBe(plan);
    expect(current().multiSelectSelectionGenRef.current).toBe(generation);
    expect(requests).toHaveLength(count);
  });
});

it('10万マスから100回なぞって解除しても全選択の複製はストローク単位', () => {
  withLargeBoard(false, ({ current, buffers, pointer, requests }) => {
    for (let i = 0; i < 100_000; i++) buffers.rawCells[i * CELL_BYTES] = 1;
    const touch = (x: number, y = 0) => ({
      pointerId: 1, pointerType: 'touch', clientX: x, clientY: y, button: 0, buttons: 0,
    }) as PointerEvent;
    let frame!: FrameRequestCallback;
    const raf = vi.fn((cb: FrameRequestCallback) => { frame = cb; return 1; });
    vi.stubGlobal('requestAnimationFrame', raf);
    vi.stubGlobal('cancelAnimationFrame', vi.fn());
    pointer.stateRef.current.paintColorId = null;
    pointer.multiSelectToolRef.current = 'rect';
    act(() => {
      handleMultiSelectPointerDown(pointer, touch(0), false);
      handleMultiSelectPointerUp(pointer, touch(999, 99));
    });
    expect(current().multiSelectCells.size).toBe(100_000);
    pointer.multiSelectToolRef.current = 'cell';
    const iter = vi.spyOn(Map.prototype, Symbol.iterator);
    try {
      act(() => {
        handleMultiSelectPointerDown(pointer, touch(0), false);
        for (let x = 1; x < 100; x++) {
          handleMultiSelectPointerMove(pointer, touch(x), pointer.rendererRef.current!);
        }
        handleMultiSelectPointerUp(pointer, touch(99));
        frame(0);
      });
      const scans = iter.mock.contexts.filter(m => m instanceof Map && m.size >= 99_900).length;
      expect(scans).toBeLessThanOrEqual(1);
    } finally {
      iter.mockRestore();
    }
    act(() => { vi.runAllTimers(); });
    expect(raf).toHaveBeenCalledTimes(1);
    expect(current().multiSelectCells.size).toBe(99_900);
    expect([...current().multiSelectCells.keys()].every(k => k >= 100)).toBe(true);
    expect(requests).toHaveLength(2);
    act(() => {
      handleMultiSelectPointerDown(pointer, touch(100), false);
      interruptMultiSelectForPinch(pointer);
    });
    expect(current().multiSelectCells.has(100)).toBe(true);
    expect(current().multiSelectCells.keys().next().value).toBe(1001);
    act(() => { vi.runAllTimers(); });
    expect(requests).toHaveLength(3);
    act(() => {
      handleMultiSelectPointerDown(pointer, touch(0), false);
      handleMultiSelectPointerMove(pointer, touch(3), pointer.rendererRef.current!);
      cancelMultiSelectPointer(pointer, 1);
      handleMultiSelectPointerUp(pointer, touch(6));
    });
    expect(current().multiSelectCells.size).toBe(99_904);
  });
});

it.each([false, true])('分割見積の各継続前に遠隔重ね塗りが届いても初回の結果を使う SAB=%s', async sab => {
  const scope = { onmessage: null as ((e: MessageEvent) => void) | null, postMessage: vi.fn() };
  vi.stubGlobal('self', scope);
  vi.resetModules();
  await import('../workers/logic.worker');
  withLargeBoard(sab, ({ current, buffers, requests, forwardPlans }) => {
    vi.stubGlobal('self', scope);
    const send = (data: object) => scope.onmessage!({ data } as MessageEvent);
    const cells = Array.from({ length: 5000 }, (_, k) => ({ x: k % 1000, y: Math.floor(k / 1000) }));
    for (const { x, y } of cells) {
      setBoardCell(buffers.rawCells, 1000, x, y, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    }
    setBoardCell(buffers.rawCells, 1000, 0, 99, { terrain: 1, factionId: 2, layers: 1 });
    send({ type: 'init', boardWidth: 1000, boardHeight: 500, skipInitialLabels: true,
      rawCellsBuffer: sab ? buffers.rawCellsBuffer : buffers.rawCellsBuffer.slice(0),
      ctrlBuffer: buffers.ctrlBuffer });
    forwardPlans(send);
    const { deps, logicPostMessage } = makeDeps({
      buffersRef: { current: buffers }, boardSyncedRef: { current: true },
      scheduleMultiSelectPlanRef: current().scheduleMultiSelectPlanRef,
    });
    logicPostMessage.mockImplementation(send);
    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    let version = 0;
    const patch = (y: number) => {
      version++;
      const bytes = new Uint8Array(FALLBACK_PATCH_STRIDE);
      bytes.set([0, 0, y, 0, 1, 1, 2 + version % 5, y === 0 ? 1 : 0, y === 0 ? 1 : 2]);
      if (buffers.ctrl) {
        buffers.rawCells.set(bytes.subarray(4, 12), y * 1000 * CELL_BYTES);
        Atomics.add(buffers.ctrl, 0, 2);
      }
      handler({ data: {
        type: sab ? 'dirtyRect' : 'dirtyRectFallback', boardVersion: version, bufferGen: 1,
        boardWidth: 1000, boardHeight: 500, minX: 0, minY: y, maxX: 0, maxY: y,
        writtenSeq: version * 2, count: 1, encirclementInvalidatedCells: [],
        geographyChanged: false, colorLayersOnly: true, recolorOnly: false,
        dirtyCells: bytes.slice(0, 12).buffer, patchBytes: bytes.buffer,
      }} as MessageEvent);
    };
    act(() => { current().addMultiSelectCells(cells); });
    const scans = vi.spyOn(current().multiSelectCellsRef.current, 'values');
    const results = () => scope.postMessage.mock.calls.map(c => c[0]).filter(m => m.type === 'multiSelectPlanResult');
    vi.advanceTimersToNextTimer();
    while (!results().length && version < 100) {
      vi.advanceTimersToNextTimer();
      if (!results().length) patch(99);
    }
    expect(version).toBeGreaterThan(1);
    const first = results()[0];
    expect(first.plan.executable).toHaveLength(5000);
    act(() => { expect(current().applyMultiSelectPlanResult(first.requestId, first.plan)).toBe(true); });
    vi.runAllTimers();
    expect(scans).toHaveBeenCalledTimes(1);
    expect(current().multiSelectPlanPending).toBe(false);
    expect(requests).toHaveLength(2);
    act(() => patch(0));
    vi.runAllTimers();
    expect(requests).toHaveLength(3);
    const second = results()[1];
    expect(second.plan.executable.find((c: { key: number }) => c.key === 0).startLayers).toBeGreaterThan(1);
    // 未通知の更新を、次に届く無関係な差分で有効扱いに戻さない。
    if (buffers.ctrl) Atomics.add(buffers.ctrl, 0, 2);
    else buffers.fallbackRev!++;
    version++;
    patch(99);
    act(() => { expect(current().applyMultiSelectPlanResult(second.requestId, second.plan)).toBe(false); });
    vi.runAllTimers();
    expect(requests).toHaveLength(4);
    scans.mockRestore();
  });
});

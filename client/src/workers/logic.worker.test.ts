import { afterEach, describe, expect, it, vi } from 'vitest';
import { DEFAULT_COST_CONFIG } from '../shared/multiPaint';
import { CELL_BYTES, FALLBACK_PATCH_STRIDE } from '../shared/protocol';

interface MockSelf {
  postMessage: ReturnType<typeof vi.fn>;
  onmessage: ((ev: MessageEvent) => void) | null;
  setTimeout: typeof globalThis.setTimeout;
  clearTimeout: typeof globalThis.clearTimeout;
}

function setBoardCell(
  raw: Uint8Array,
  boardSize: number,
  x: number,
  y: number,
  opts: {
    terrain?: number;
    colorId?: number;
    layers?: number;
    isCore?: boolean;
    factionId?: number;
    oldCoreFaction?: number;
    oldCoreTtl?: number;
  }
): void {
  const off = (y * boardSize + x) * CELL_BYTES;
  const terrain = opts.terrain ?? 1;
  raw[off] = terrain & 1;
  raw[off + 1] = opts.colorId ?? 0;
  raw[off + 2] = opts.layers ?? 0;
  raw[off + 3] = (opts.isCore ? 1 : 0) | (((opts.oldCoreTtl ?? 0) & 0x0f) << 4);
  const fid = opts.factionId ?? 0;
  raw[off + 4] = fid & 0xff;
  raw[off + 5] = (fid >> 8) & 0xff;
  const oldFid = opts.oldCoreFaction ?? 0;
  raw[off + 6] = oldFid & 0xff;
  raw[off + 7] = (oldFid >> 8) & 0xff;
}

async function setupLogicWorker(boardSize: number, raw: Uint8Array, height = boardSize) {
  vi.resetModules();
  const mockSelf: MockSelf = {
    postMessage: vi.fn(),
    onmessage: null,
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  };
  vi.stubGlobal('self', mockSelf);
  await import('./logic.worker');
  expect(mockSelf.onmessage).not.toBeNull();
  mockSelf.onmessage!({
    data: {
      type: 'init',
      boardWidth: boardSize, boardHeight: height,
      rawCellsBuffer: raw.buffer,
      skipInitialLabels: true,
      labelGen: 1,
    },
  } as MessageEvent);
  mockSelf.postMessage.mockClear();

  const inspect = (overrides: Record<string, unknown>) => {
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 1,
        x: 0,
        y: 0,
        myFactionId: 1,
        isLoggedIn: true,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: true,
        canRecolor: true,
        phase: 'active',
        ...overrides,
      },
    } as MessageEvent);
    const call = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(call).toBeDefined();
    return call![0].info;
  };

  return { mockSelf, inspect };
}

describe('logic.worker inspectCell', () => {
  it.each([true, false])('開発見積もりに一括更新途中の値を混ぜない SAB=%s', async sab => {
    vi.useFakeTimers();
    try {
      const raw = new Uint8Array(4 * CELL_BYTES);
      for (const x of [0, 1]) setBoardCell(raw, 2, x, 0, { factionId: 1, isCore: true });
      const { mockSelf } = await setupLogicWorker(2, raw);
      const send = (data: object) => mockSelf.onmessage!({ data } as MessageEvent);
      const dev = sab ? new Uint8Array(new SharedArrayBuffer(8), 0, 4) : new Uint8Array(4);
      send({ type: 'init', boardWidth: 2, boardHeight: 2, rawCellsBuffer: raw.buffer,
        devCellsBuffer: dev.buffer, skipInitialLabels: true });
      send({ type: 'devReady', ready: true });
      const seq = sab ? new Int32Array(dev.buffer, 4) : null;
      dev.set([2, 1]);
      if (seq) Atomics.store(seq, 0, 1);
      else dev[1] = 2;
      mockSelf.postMessage.mockClear();
      send({ type: 'planMultiSelect', requestId: 1, mode: 2, myFactionId: 1, isLoggedIn: true,
        phase: 'active', warFactionIds: [], cells: [{ x: 0, y: 0 }, { x: 1, y: 0 }],
        maxDevelopment: 5, targetLayers: 3, availableAp: 1000 });
      if (seq) {
        expect(mockSelf.postMessage).not.toHaveBeenCalled();
        dev[1] = 2;
        Atomics.store(seq, 0, 2);
        vi.runOnlyPendingTimers();
      }
      expect(mockSelf.postMessage.mock.calls.at(-1)?.[0].plan).toMatchObject({
        totalActionCount: 2, totalCostAp: 200, ...(sab ? { developmentSeq: 2 } : {}),
      });
    } finally { vi.useRealTimers(); }
  });

  it('同期待ちの開発度を伏せ、正式Lv2→3で費用も同時に更新する', async () => {
    const raw = new Uint8Array(4 * CELL_BYTES);
    setBoardCell(raw, 2, 0, 0, { factionId: 1, isCore: true, layers: 10 });
    const { mockSelf, inspect } = await setupLogicWorker(2, raw);
    const send = (data: object) => mockSelf.onmessage!({ data } as MessageEvent);
    send({ type: 'devSnapshot', boardWidth: 2, boardHeight: 2, devBytes: new Uint8Array([2,0,0,0]).buffer });
    expect(inspect({}).development).toBeUndefined();
    expect(inspect({ mode: 2 }).canExecute).toBe(false);
    send({ type: 'devReady', ready: true, generation: 2 });
    expect(inspect({ mode: 2 })).toMatchObject({ canExecute: true, developmentGeneration: 2 });
    expect(inspect({})).toMatchObject({ development: 2, nextDevApCost: 100 });
    send({ type: 'patchDevFallback', boardWidth: 2, boardHeight: 2, count: 1,
      patchBytes: new Uint8Array([0,0,0,0,3]).buffer });
    expect(inspect({})).toMatchObject({ development: 3, nextDevApCost: 150 });
    send({ type: 'devReady', ready: false });
    expect(inspect({}).nextDevApCost).toBeUndefined();
    expect(inspect({ mode: 2 }).canExecute).toBe(false);
    send({ type: 'devReady', ready: true, generation: 4 });
    expect(inspect({ mode: 2 })).toMatchObject({ canExecute: true, developmentGeneration: 4 });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it.each([false, true])('外交版の更新と同サイズ盤面の再同期を反映する SAB=%s', async (sab) => {
    const size = 8;
    const len = size * size * CELL_BYTES;
    const raw = new Uint8Array(sab ? new SharedArrayBuffer(len) : new ArrayBuffer(len));
    setBoardCell(raw, size, 1, 1, { factionId: 1, isCore: true, layers: 1 });
    setBoardCell(raw, size, 2, 1, { factionId: 2, layers: 1 });
    const { mockSelf } = await setupLogicWorker(size, raw);
    const send = (data: unknown) => mockSelf.onmessage!({ data } as MessageEvent);
    const init = { type: 'init', boardWidth: size, boardHeight: size, rawCellsBuffer: raw.buffer,
      ctrlBuffer: sab ? new SharedArrayBuffer(16) : undefined, skipInitialLabels: true };
    send(init);
    const sync = (revision: number, war: boolean) => send({
      type: 'setInspectContext', revision, context: {
        myFactionId: 1, isLoggedIn: true, canDeclareWar: true, canRecolor: true,
        warFactionIds: war ? [2] : [], allWarPairs: war ? [[1, 2]] : [],
        truceFactions: [{ factionId: 2, remainingTicks: 3 }],
      },
    });
    const request = (revision: number) => {
      mockSelf.postMessage.mockClear();
      send({ type: 'inspect', revision, requestId: 100 + revision, slot: 'pendingWar',
        x: 2, y: 1, mode: 0, selectedColorId: 1, phase: 'active' });
      return mockSelf.postMessage.mock.calls[0]?.[0];
    };
    sync(1, false);
    expect(request(1).info.blockedReason).toContain('停戦');
    sync(2, true);
    expect(request(1)).toBeUndefined();
    expect(request(2)).toMatchObject({ revision: 2, info: { canExecute: true, needsWarConfirm: false } });
    send(sab ? { type: 'invalidateSabCache', resetTerrain: true } : init);
    expect(request(2)).toBeUndefined();
    sync(3, false);
    expect(request(3).info.blockedReason).toContain('停戦');
  });

  it('1000×500 の孤立2万マスを一度だけ走査し、橋の開通と再初期化を反映する', async () => {
    const width = 1000, height = 500;
    const raw = new Uint8Array(width * height * CELL_BYTES);
    for (let i = 0; i < raw.length; i += CELL_BYTES) raw[i] = 1;
    for (let y = 0; y < 100; y++) {
      for (let x = 0; x < 200; x++) setBoardCell(raw, width, x, y, { factionId: 1, layers: 1 });
    }
    setBoardCell(raw, width, 201, 0, { factionId: 1, isCore: true });
    const { mockSelf, inspect } = await setupLogicWorker(1, new Uint8Array(CELL_BYTES));
    const init = () => mockSelf.onmessage!({ data: {
      type: 'init', boardWidth: width, boardHeight: height,
      rawCellsBuffer: raw.slice().buffer, skipInitialLabels: true,
    } } as MessageEvent);
    init();
    const enc = await import('../shared/encirclement');
    const original = enc.isCellSupplied;
    let visits = 0;
    const spy = vi.spyOn(enc, 'isCellSupplied').mockImplementation((...args) => {
      args[10] = () => { visits++; };
      return original(...args);
    });
    try {
      expect(inspect({}).canExecute).toBe(false);
      expect(visits).toBe(20000);
      visits = 0;
      expect(inspect({ x: 199, y: 99 }).canExecute).toBe(false);
      expect(visits).toBe(0);
      const patch = new Uint8Array(FALLBACK_PATCH_STRIDE);
      new DataView(patch.buffer).setUint16(0, 200, true);
      setBoardCell(patch.subarray(4), 1, 0, 0, { factionId: 1 });
      mockSelf.onmessage!({ data: { type: 'patchFallback', boardWidth: width,
        boardHeight: height, patchBytes: patch.buffer, count: 1 } } as MessageEvent);
      expect(inspect({}).canExecute).toBe(true);
      init();
      expect(inspect({}).canExecute).toBe(false);
      expect(visits).toBe(20000);
    } finally {
      spy.mockRestore();
    }
  });

  it('100交戦ペアの自国中核ホバー100回で外交表を列挙しない', async () => {
    const raw = new Uint8Array(1000 * 500 * CELL_BYTES);
    setBoardCell(raw, 1000, 1, 1, { factionId: 1, layers: 1, isCore: true });
    const { mockSelf, inspect } = await setupLogicWorker(1000, raw, 500);
    let enumerations = 0;
    const support = new Proxy(Object.fromEntries(Array.from({ length: 100 }, (_, i) =>
      [`1:${i + 2}`, [102]])), { ownKeys(target) { enumerations++; return Reflect.ownKeys(target); } });
    mockSelf.onmessage!({ data: { type: 'setSeaSupplySupport', support } } as MessageEvent);
    for (let i = 0; i < 100; i++) expect(inspect({ x: 1, y: 1 }).canExecute).toBe(true);
    expect(enumerations).toBe(0);
  });

  it('共同参戦の変更・隣接敵・発進港の中核変更で孤立判定を更新する', async () => {
    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1 });
    }
    setBoardCell(raw, size, 1, 9, { factionId: 1, isCore: true });
    setBoardCell(raw, size, 5, 3, { factionId: 1, layers: 1 });
    const { mockSelf, inspect } = await setupLogicWorker(size, raw);
    const allowed = () => inspect({ x: 5, y: 3 }).canExecute;
    const patch = (y: number, factionId: number, isCore = false) => {
      const bytes = new Uint8Array(FALLBACK_PATCH_STRIDE);
      bytes[0] = 5;
      bytes[2] = y;
      setBoardCell(bytes.subarray(4), 1, 0, 0, { factionId, isCore });
      mockSelf.onmessage!({ data: { type: 'patchFallback', boardWidth: size,
        boardHeight: size, patchBytes: bytes.buffer, count: 1 } } as MessageEvent);
    };
    const support = (enabled: boolean) => mockSelf.onmessage!({ data: {
      type: 'setSeaSupplySupport', support: enabled ? { '1:2': [3] } : undefined,
    } } as MessageEvent);
    expect(allowed()).toBe(false);
    support(true);
    patch(4, 2);
    expect(allowed()).toBe(false);
    patch(1, 3, true);
    expect(allowed()).toBe(true);
    patch(1, 3);
    expect(allowed()).toBe(false);
    patch(4, 0);
    patch(1, 3, true);
    expect(allowed()).toBe(false);
    patch(4, 2);
    expect(allowed()).toBe(true);
    support(false);
    expect(allowed()).toBe(false);
    support(true);
    expect(allowed()).toBe(true);
    support(false);
    expect(allowed()).toBe(false);
    patch(1, 1, true);
    expect(allowed()).toBe(true);
  });

  it('海域・非activeフェーズ・旧中核跡の不可判定と勢力設立コストを返す', async () => {
    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    // (1,1): 空き地、 (2,2): 旧中核跡あり、(0,0): 海域
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0 });
    setBoardCell(raw, size, 2, 2, {
      terrain: 1,
      factionId: 0,
      oldCoreFaction: 5,
      oldCoreTtl: 3,
    });

    const { inspect } = await setupLogicWorker(size, raw);

    const sea = inspect({ x: 0, y: 0, myFactionId: 0 });
    expect(sea.canExecute).toBe(false);
    expect(sea.actionLabel).toBe('海域');

    const prep = inspect({ x: 1, y: 1, myFactionId: 0, phase: 'preparation' });
    expect(prep.canExecute).toBe(false);
    expect(prep.actionLabel).toBe('準備フェーズ');

    const oldCore = inspect({ x: 2, y: 2, myFactionId: 0 });
    expect(oldCore.canExecute).toBe(false);
    expect(oldCore.actionLabel).toBe('他勢力の旧中核跡');

    const found = inspect({
      x: 1,
      y: 1,
      myFactionId: 0,
      costConfig: { claim_cost: 7 },
    });
    expect(found.canExecute).toBe(true);
    expect(found.isEnclave).toBe(false);
    expect(found.costAp).toBe(7);
  });

  it('飛び地判定・中核距離ペナルティ・重ね塗り上限を正しく計算する', async () => {
    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setBoardCell(raw, size, 2, 2, {
      terrain: 1,
      factionId: 1,
      isCore: true,
      layers: 2,
    });
    setBoardCell(raw, size, 3, 2, {
      terrain: 1,
      factionId: 1,
      isCore: false,
      layers: 3,
    });
    setBoardCell(raw, size, 8, 2, { terrain: 1, factionId: 0 });

    const { inspect } = await setupLogicWorker(size, raw);

    // 離れた内陸の空き地 (8,2): 隣接も海上補給もないため不可
    const enclave = inspect({
      x: 8,
      y: 2,
      myFactionId: 1,
      costConfig: {
        claim_cost: 5,
        core_distance_threshold: 2,
        core_distance_rate: 1,
      },
    });
    expect(enclave.canExecute).toBe(false);
    expect(enclave.isEnclave).toBe(true);
    expect(enclave.blockedHelp).toBe('supply');
    expect(enclave.blockedReason).toContain('海上補給');

    // 自勢力重ね塗り: 上限未満は許可、上限到達時は拒否
    const reinforceOk = inspect({
      x: 3,
      y: 2,
      myFactionId: 1,
      maxLayers: 4,
      costConfig: { reinforce_cost: 4 },
    });
    expect(reinforceOk.canExecute).toBe(true);
    expect(reinforceOk.costAp).toBe(4);

    const reinforceBlocked = inspect({
      x: 3,
      y: 2,
      myFactionId: 1,
      maxLayers: 3,
    });
    expect(reinforceBlocked.canExecute).toBe(false);
    expect(reinforceBlocked.blockedHelp).toBe('layers');
    expect(reinforceBlocked.blockedReason).toContain('最大3層');
  });

  it('海を隔てた空き地沿岸は自勢力の中核連結港がある場合のみ許可される', async () => {
    const seaSize = 12;
    const seaRaw = new Uint8Array(seaSize * seaSize * CELL_BYTES);
    for (let y = 0; y < seaSize; y++) {
      for (let x = 0; x < seaSize; x++) {
        setBoardCell(seaRaw, seaSize, x, y, { terrain: y === 4 ? 0 : 1, factionId: 0 });
      }
    }
    setBoardCell(seaRaw, seaSize, 2, 3, { terrain: 1, factionId: 1, isCore: false, layers: 1 });
    const isolated = (await setupLogicWorker(seaSize, seaRaw)).inspect({ x: 6, y: 5, myFactionId: 1 });
    expect(isolated.canExecute).toBe(false);
    expect(isolated.blockedReason).toContain('海上補給');

    setBoardCell(seaRaw, seaSize, 2, 2, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    const supplied = (await setupLogicWorker(seaSize, seaRaw)).inspect({
      x: 6,
      y: 5,
      myFactionId: 1,
      costConfig: { claim_cost: 5, core_distance_threshold: 2, core_distance_rate: 1 },
    });
    expect(supplied.canExecute).toBe(true);
    expect(supplied.isEnclave).toBe(true);
  });

  it('敵領土攻撃時の保護・停戦・開戦権限・戦争中コストを正しく判定する', async () => {
    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    // 自勢力中核 (4,4) に隣接する敵領土 (5,4)
    setBoardCell(raw, size, 4, 4, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    setBoardCell(raw, size, 5, 4, { terrain: 1, factionId: 2, isCore: true, layers: 2 });

    const { inspect } = await setupLogicWorker(size, raw);

    const protectedRes = inspect({
      x: 5,
      y: 4,
      myFactionId: 1,
      protectedFactions: [{ factionId: 2, remainingTicks: 5 }],
    });
    expect(protectedRes.canExecute).toBe(false);
    expect(protectedRes.blockedReason).toContain('保護期間中');

    const truceRes = inspect({
      x: 5,
      y: 4,
      myFactionId: 1,
      truceFactions: [{ factionId: 2, remainingTicks: 3 }],
    });
    expect(truceRes.canExecute).toBe(false);
    expect(truceRes.blockedHelp).toBe('war');
    expect(truceRes.blockedReason).toContain('停戦期間中');

    const noWarPerm = inspect({
      x: 5,
      y: 4,
      myFactionId: 1,
      canDeclareWar: false,
    });
    expect(noWarPerm.canExecute).toBe(false);
    expect(noWarPerm.blockedReason).toContain('開戦権限');

    const needsConfirm = inspect({
      x: 5,
      y: 4,
      myFactionId: 1,
      canDeclareWar: true,
    });
    expect(needsConfirm.canExecute).toBe(true);
    expect(needsConfirm.needsWarConfirm).toBe(true);

    const atWar = inspect({
      x: 5,
      y: 4,
      myFactionId: 1,
      warFactionIds: [2],
    });
    expect(atWar.canExecute).toBe(true);
    expect(atWar.needsWarConfirm).toBe(false);
    expect(atWar.costAp).toBeGreaterThan(0);
  });
});

describe('logic.worker patchSabDirty', () => {
  it('同盟領の補強では遠隔橋の切断をpatch前に検知し競合時は再試行する', async () => {
    vi.useFakeTimers();
    try {
      const raw = new Uint8Array(new SharedArrayBuffer(64 * CELL_BYTES));
      const ctrl = new Int32Array(new SharedArrayBuffer(16));
      for (let i = 0; i < 64; i++) setBoardCell(raw, 8, i % 8, i >> 3, {});
      for (let x = 0; x < 8; x++) setBoardCell(raw, 8, x, 3, { factionId: 2, isCore: !x, layers: 1 });
      const { mockSelf, inspect } = await setupLogicWorker(8, raw);
      mockSelf.onmessage!({ data: { type: 'init', boardWidth: 8, boardHeight: 8,
        rawCellsBuffer: raw.buffer, ctrlBuffer: ctrl.buffer, skipInitialLabels: true } } as MessageEvent);
      const args = { x: 7, y: 3, slot: 'selected', support: { reinforceAllies: [2], allies: [[2]] } };
      expect(inspect(args).canExecute).toBe(true);
      setBoardCell(raw, 8, 2, 3, {});
      Atomics.store(ctrl, 0, 2);
      expect(inspect(args).canExecute).toBe(false);
      expect(inspect({ ...args, x: 0 }).canExecute).toBe(true);
      mockSelf.postMessage.mockClear();
      Atomics.store(ctrl, 0, 3);
      mockSelf.onmessage!({ data: { type: 'inspect', requestId: 2, ...args, myFactionId: 1,
        mode: 0, isLoggedIn: true, phase: 'active', warFactionIds: [] } } as MessageEvent);
      expect(mockSelf.postMessage).not.toHaveBeenCalled();
      setBoardCell(raw, 8, 2, 3, { factionId: 2, layers: 1 });
      Atomics.store(ctrl, 0, 4);
      vi.runOnlyPendingTimers();
      expect(mockSelf.postMessage.mock.calls.at(-1)?.[0].info.canExecute).toBe(true);
    } finally { vi.useRealTimers(); }
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function buildDirtyCellsBuffer(
    items: Array<{
      x: number;
      y: number;
      terrain: number;
      colorId: number;
      layers: number;
      isCore: boolean;
      factionId: number;
    }>
  ): ArrayBuffer {
    const buf = new ArrayBuffer(items.length * 12);
    const view = new DataView(buf);
    const bytes = new Uint8Array(buf);
    items.forEach((item, idx) => {
      const off = idx * 12;
      view.setUint16(off, item.x, true);
      view.setUint16(off + 2, item.y, true);
      bytes[off + 4] = item.terrain & 1;
      bytes[off + 5] = item.colorId;
      bytes[off + 6] = item.layers;
      bytes[off + 7] = item.isCore ? 1 : 0;
      bytes[off + 8] = item.factionId & 0xff;
      bytes[off + 9] = (item.factionId >> 8) & 0xff;
    });
    return buf;
  }

  it('連結取込と1マス差分を繰り返しても確定コピーは初回だけ作る', async () => {
    vi.resetModules();
    const worker: MockSelf = { postMessage: vi.fn(), onmessage: null,
      setTimeout: globalThis.setTimeout, clearTimeout: globalThis.clearTimeout };
    vi.stubGlobal('self', worker);
    await import('./logic.worker');
    const send = (data: object) => worker.onmessage!({ data } as MessageEvent);
    const rawCells = new Uint8Array(new SharedArrayBuffer(16 * 16 * CELL_BYTES));
    const ctrl = new Int32Array(new SharedArrayBuffer(16));
    const dims = { boardWidth: 16, boardHeight: 16 };
    setBoardCell(rawCells, 16, 0, 0, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    const original = Uint8Array.prototype.set;
    let copies = 0;
    const spy = vi.spyOn(Uint8Array.prototype, 'set').mockImplementation(function(this: Uint8Array, src, offset) {
      if (src.length === rawCells.length) copies++;
      original.call(this, src, offset);
    });
    try {
      send({ type: 'init', ...dims, rawCellsBuffer: rawCells.buffer, ctrlBuffer: ctrl.buffer,
        captureId: 5, skipInitialLabels: false, labelGen: 1 });
      for (let x = 0; x <= 10; x++) {
        if (x) {
          const cell = { x, y: 0, terrain: 1, colorId: 1, layers: 1, isCore: false, factionId: 1 };
          setBoardCell(rawCells, 16, x, 0, cell);
          ctrl[0] += 2;
          send({ type: 'patchSabDirty', ...dims, dirtyCells: buildDirtyCellsBuffer([cell]), writtenSeq: ctrl[0] });
        }
        const reply = { postMessage: vi.fn(), close: vi.fn() };
        send({ type: 'captureAutoPaint', reply, params: {
          existingTargets: { cells: [], rects: [] }, snapshot: null,
          cluster: { ...dims, rawCells, ctrl, captureId: 5, terrainRev: 0, x: 0, y: 0, factionId: 1 },
        } });
        expect(reply.postMessage.mock.calls[0][0]).toMatchObject({ capturedCells: x + 1 });
      }
      expect(copies).toBe(1);
    } finally { spy.mockRestore(); }
  });

  it('SAB 共有メモリが先行更新されても writtenSeq に基づき cachedSnapshot を連続差分更新でき、ギャップ時は無効化する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 2, 2, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    // skipInitialLabels=false で cachedSnapshot と lastSnapshotSeq=2 を初期化する
    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: false,
        labelGen: 1,
      },
    } as MessageEvent);

    // SAB の ctrl[0] が別値（書き込み中 101 など）に先行しても、writtenSeq=4, 6 を連続適用できること
    ctrl[0] = 101;
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size, boardHeight: size,
        dirtyCells: buildDirtyCellsBuffer([
          { x: 3, y: 2, terrain: 1, colorId: 5, layers: 1, isCore: false, factionId: 1 },
        ]),
        writtenSeq: 4,
      },
    } as MessageEvent);
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size, boardHeight: size,
        dirtyCells: buildDirtyCellsBuffer([
          { x: 4, y: 2, terrain: 1, colorId: 5, layers: 2, isCore: false, factionId: 1 },
        ]),
        writtenSeq: 6,
      },
    } as MessageEvent);

    mockSelf.onmessage!({ data: { type: 'repackOnly', writtenSeq: 8 } } as MessageEvent);
    // 最新の SAB seq=8 で recomputeLabels すると、rawCells 本体は未更新でもパッチ済み cachedSnapshot が参照される
    ctrl[0] = 8;
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: { type: 'recomputeLabels', labelGen: 2 },
    } as MessageEvent);
    const afterContinuous = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'factionLabels'
    );
    const continuousAnchor = afterContinuous?.[0].labels.find(
      (l: { factionId: number }) => l.factionId === 1
    );
    expect(continuousAnchor?.cellCount).toBe(3);

    // 直近の差分がキューに残っていても適用済みのスナップショットを再利用する。
    ctrl[0] = 10;
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({ data: { type: 'recomputeLabels', labelGen: 3 } } as MessageEvent);
    const recent = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'factionLabels');
    expect(recent?.[0].labels).toEqual(afterContinuous?.[0].labels);

    // writtenSeq が 8 -> 12 に飛んだ場合は cachedSnapshot を無効化し、rawCells 本体（1マス）を再読込させる
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size, boardHeight: size,
        dirtyCells: buildDirtyCellsBuffer([
          { x: 5, y: 2, terrain: 1, colorId: 5, layers: 3, isCore: false, factionId: 1 },
        ]),
        writtenSeq: 12,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: { type: 'recomputeLabels', labelGen: 3 },
    } as MessageEvent);
    const afterGap = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'factionLabels'
    );
    const gapAnchor = afterGap?.[0].labels.find(
      (l: { factionId: number }) => l.factionId === 1
    );
    expect(gapAnchor?.cellCount).toBe(1);
  });

  it('SeqLock 競合中に selected と hover の inspect を連続送信してもスロット別リトライにより両方応答される', async () => {
    vi.useFakeTimers();
    try {
      vi.resetModules();
      const mockSelf: MockSelf = {
        postMessage: vi.fn(),
        onmessage: null,
        setTimeout: globalThis.setTimeout,
        clearTimeout: globalThis.clearTimeout,
      };
      vi.stubGlobal('self', mockSelf);
      await import('./logic.worker');

      const size = 16;
      const raw = new Uint8Array(size * size * CELL_BYTES);
      setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0 });
      setBoardCell(raw, size, 2, 2, { terrain: 1, factionId: 0 });
      const ctrl = new Int32Array(new ArrayBuffer(16));
      ctrl[0] = 1; // 書き込み中（奇数）で SeqLock 競合を再現

      mockSelf.onmessage!({
        data: {
          type: 'init',
          boardWidth: size, boardHeight: size,
          rawCellsBuffer: raw.buffer,
          ctrlBuffer: ctrl.buffer,
          skipInitialLabels: true,
        },
      } as MessageEvent);
      mockSelf.postMessage.mockClear();

      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId: 101,
          slot: 'selected',
          x: 1,
          y: 1,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [],
          canDeclareWar: false,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId: 102,
          slot: 'hover',
          x: 2,
          y: 2,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [],
          canDeclareWar: false,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      expect(mockSelf.postMessage).not.toHaveBeenCalled();

      ctrl[0] = 2; // 書き込み完了
      vi.advanceTimersByTime(20);

      const ids = mockSelf.postMessage.mock.calls
        .filter((c) => c[0]?.type === 'inspectResult')
        .map((c) => c[0].requestId);
      expect(ids).toContain(101);
      expect(ids).toContain(102);

      // 競合が上限回数まで継続した場合はスロット付き inspectFailed を1回だけ通知し、競合解消後の再照会で回復する
      mockSelf.postMessage.mockClear();
      ctrl[0] = 3; // 再び書き込み中（奇数）
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId: 103,
          slot: 'hover',
          x: 2,
          y: 2,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [],
          canDeclareWar: false,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      vi.advanceTimersByTime(1000);
      expect(mockSelf.postMessage).toHaveBeenCalledTimes(1);
      expect(mockSelf.postMessage).toHaveBeenCalledWith({
        type: 'inspectFailed',
        requestId: 103,
        slot: 'hover',
      });

      mockSelf.postMessage.mockClear();
      ctrl[0] = 4; // 競合解消
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId: 104,
          slot: 'hover',
          x: 2,
          y: 2,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [],
          canDeclareWar: false,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      expect(mockSelf.postMessage).toHaveBeenCalledWith(
        expect.objectContaining({
          type: 'inspectResult',
          requestId: 104,
        })
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it('SAB キャッシュ確立後の微差 curSeq 進行時は inspect が 8MB 全コピーへ落ちず cachedSnapshot を再利用する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    setBoardCell(raw, size, 12, 12, { terrain: 1, factionId: 0 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: false,
        labelGen: 1,
      },
    } as MessageEvent);

    // raw 本体側だけ進めて curSeq=4 にした状態で inspect しても、cachedSnapshot の内容を破壊せず即応答する
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0 });
    ctrl[0] = 4;
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 201,
        slot: 'hover',
        x: 12,
        y: 12,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: false,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);

    const res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].requestId).toBe(201);
    expect(res?.[0].info?.isEnclave).toBe(true);
  });

  it('SAB で writtenSeq=undefined の patchSabDirty 受信後はキャッシュを無効化し inspect が最新盤面を返す', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    setBoardCell(raw, size, 12, 12, { terrain: 1, factionId: 0 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: false,
        labelGen: 1,
      },
    } as MessageEvent);

    // 1024マス超の更新想定: rawCells を書き換えて ctrl[0] を +2 し、空の patchSabDirty(writtenSeq: undefined) を送る
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0 });
    ctrl[0] = 4;
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size, boardHeight: size,
        dirtyCells: new ArrayBuffer(0),
        writtenSeq: undefined,
      },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 202,
        slot: 'hover',
        x: 12,
        y: 12,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: false,
        canRecolor: false,
        phase: 'active',
        costConfig: { claim_cost: 5, core_distance_threshold: 2, core_distance_rate: 0.5 },
      },
    } as MessageEvent);

    const res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].requestId).toBe(202);
    // 領土が0になっているため飛び地ではなく通常の空き地判定になる
    expect(res?.[0].info?.isEnclave).toBe(false);
  });

  it('SAB キャッシュと検査対象セルの隣接状態が食い違った場合は強制再読込して busy ループに陥らない', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 2, 2, { terrain: 1, factionId: 1, isCore: true, layers: 1 });
    setBoardCell(raw, size, 8, 8, { terrain: 1, factionId: 0 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: false,
        labelGen: 1,
      },
    } as MessageEvent);

    // 隣接マス (7,8) が自領土になり ctrl[0]=4 に進んだがキャッシュが未更新の状態を再現
    setBoardCell(raw, size, 7, 8, { terrain: 1, factionId: 1, layers: 1 });
    ctrl[0] = 4;
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 203,
        slot: 'hover',
        x: 8,
        y: 8,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: false,
        canRecolor: false,
        phase: 'active',
        costConfig: { claim_cost: 5, core_distance_threshold: 1, core_distance_rate: 0.5 },
      },
    } as MessageEvent);

    const res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].requestId).toBe(203);
    expect(res?.[0].info?.isEnclave).toBe(false);
    expect(res?.[0].info?.adjacent).toBe(true);
  });

  it('invalidateSabCache により ctl seq 差が小さくても古い SAB キャッシュを破棄して再読込する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 16;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 8, 8, { terrain: 1, factionId: 0 });
    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: true,
        labelGen: 1,
      },
    } as MessageEvent);

    // 初回 inspect で seq=2 のスナップショットをキャッシュさせる（空き地）
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 301,
        slot: 'hover',
        x: 8,
        y: 8,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: false,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);
    let res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].info?.factionId).toBe(0);

    // 大型差分省略時と同等に rawCells を直接更新し seq=+2（<=16）にする
    setBoardCell(raw, size, 8, 8, { terrain: 1, factionId: 3, layers: 2 });
    ctrl[0] = 4;

    // invalidateSabCache 送信によりキャッシュが破棄され、最新の factionId=3 を読み取る
    mockSelf.onmessage!({
      data: { type: 'invalidateSabCache' },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 302,
        slot: 'hover',
        x: 8,
        y: 8,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [],
        canDeclareWar: false,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);
    res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].requestId).toBe(302);
    expect(res?.[0].info?.factionId).toBe(3);
  });

  it('包囲中の敵占領地を inspect すると包囲ボーナス(-45%)適用後のコストと割引前コストを返す', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setBoardCell(raw, size, 5 + dx, 5 + dy, {
          terrain: 1,
          factionId: 1,
          layers: 1,
          isCore: dx === -1 && dy === -1,
        });
      }
    }
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 2, layers: 10, isCore: false });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 401,
        slot: 'hover',
        x: 5,
        y: 5,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [2],
        allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
        canDeclareWar: true,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);

    const res = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res?.[0].requestId).toBe(401);
    expect(res?.[0].info?.costAp).toBe(6);
    expect(res?.[0].info?.costBeforeDiscount).toBe(10);
    expect(res?.[0].info?.encirclementBonusPct).toBe(45);
  });

  it('setEncirclementTicks に応じて inspect が段階割引率を計算しパッチの所有者変化で失効する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 10, 10, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setBoardCell(raw, size, 5 + dx, 5 + dy, {
          terrain: 1,
          factionId: 1,
          layers: 1,
          isCore: dx === -1 && dy === -1,
        });
      }
    }
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 2, layers: 10 });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const runInspect = (requestId: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 5,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 5,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult')?.[0];
    };

    // 0 Tick 経過: 割引 0% (10 AP)
    const r0 = runInspect(410);
    expect(r0?.info?.costAp).toBe(10);
    expect(r0?.info?.encirclementBonusPct ?? 0).toBe(0);

    // 2 Tick 経過 (5 Tick 陥落設定 → 23%): 10 AP -> 8 AP
    const targetIdx = 5 * size + 5;
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 2]] },
    } as MessageEvent);
    const r2 = runInspect(411);
    expect(r2?.info?.costAp).toBe(8);
    expect(r2?.info?.encirclementBonusPct).toBe(23);

    // 4 Tick 経過 (最大段階 45%): 10 AP -> 6 AP
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]] },
    } as MessageEvent);
    const r4 = runInspect(412);
    expect(r4?.info?.costAp).toBe(6);
    expect(r4?.info?.encirclementBonusPct).toBe(45);

    // 勢力1が奪取→勢力2が奪還しても古い包囲経過は削除され 0% に戻る
    const sendPatch = (factionId: number) => {
      const cell = new Uint8Array(size * size * CELL_BYTES);
      setBoardCell(cell, size, 5, 5, { terrain: 1, factionId, layers: 10 });
      const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
      const dv = new DataView(patchBuf);
      dv.setUint16(0, 5, true);
      dv.setUint16(2, 5, true);
      new Uint8Array(patchBuf, 4, CELL_BYTES).set(
        cell.subarray(targetIdx * CELL_BYTES, (targetIdx + 1) * CELL_BYTES)
      );
      mockSelf.onmessage!({
        data: { type: 'patchFallback', boardWidth: size, boardHeight: size, count: 1, patchBytes: patchBuf },
      } as MessageEvent);
    };
    sendPatch(1);
    sendPatch(2);
    const rAfterRecapture = runInspect(413);
    expect(rAfterRecapture?.info?.costAp).toBe(10);
    expect(rAfterRecapture?.info?.encirclementBonusPct ?? 0).toBe(0);

    // 再度経過 Tick を設定したあと init / invalidateSabCache(resetTerrain: true) でクリアされること
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]] },
    } as MessageEvent);
    expect(runInspect(414)?.info?.encirclementBonusPct).toBe(45);

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.slice().buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    expect(runInspect(415)?.info?.encirclementBonusPct ?? 0).toBe(0);

    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]] },
    } as MessageEvent);
    expect(runInspect(416)?.info?.encirclementBonusPct).toBe(45);

    mockSelf.onmessage!({
      data: { type: 'invalidateSabCache', resetTerrain: true },
    } as MessageEvent);
    expect(runInspect(417)?.info?.encirclementBonusPct ?? 0).toBe(0);

    // clearEncirclementTicks のみ指定時も地形キャッシュを保ちつつ包囲経過 Tick をクリアすること
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]] },
    } as MessageEvent);
    expect(runInspect(418)?.info?.encirclementBonusPct).toBe(45);
    mockSelf.onmessage!({
      data: { type: 'invalidateSabCache', clearEncirclementTicks: true },
    } as MessageEvent);
    expect(runInspect(419)?.info?.encirclementBonusPct ?? 0).toBe(0);

    // 1,024 マス超の SAB 大差分（空バッファの patchSabDirty）でも包囲経過 Tick がクリアされること
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]] },
    } as MessageEvent);
    expect(runInspect(420)?.info?.encirclementBonusPct).toBe(45);
    mockSelf.onmessage!({
      data: { type: 'patchSabDirty', boardWidth: size, boardHeight: size, dirtyCells: new ArrayBuffer(0) },
    } as MessageEvent);
    expect(runInspect(421)?.info?.encirclementBonusPct ?? 0).toBe(0);

    // HTTP版12（所有A=2、経過4）の採用後に WS版11（B=1）→WS版12（A=2）が届いても経過を保持し、版13（B=1）で削除する
    const sendVersionedFallbackPatch = (factionId: number, boardVersion: number) => {
      const cell = new Uint8Array(size * size * CELL_BYTES);
      setBoardCell(cell, size, 5, 5, { terrain: 1, factionId, layers: 10 });
      const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
      const dv = new DataView(patchBuf);
      dv.setUint16(0, 5, true);
      dv.setUint16(2, 5, true);
      new Uint8Array(patchBuf, 4, CELL_BYTES).set(
        cell.subarray(targetIdx * CELL_BYTES, (targetIdx + 1) * CELL_BYTES)
      );
      mockSelf.onmessage!({
        data: {
          type: 'patchFallback',
          boardWidth: size,
          boardHeight: size,
          count: 1,
          patchBytes: patchBuf,
          boardVersion,
        },
      } as MessageEvent);
    };
    mockSelf.onmessage!({
      data: { type: 'setEncirclementTicks', cells: [[targetIdx, 2, 4]], boardVersion: 10, contentId: 7 },
    } as MessageEvent);
    expect(mockSelf.postMessage).toHaveBeenCalledWith({ type: 'encirclementTicksReady', contentId: 7 });
    mockSelf.onmessage!({
      data: { type: 'advanceEncirclementTicks', boardVersion: 12, contentId: 7 },
    } as MessageEvent);
    sendVersionedFallbackPatch(1, 11);
    sendVersionedFallbackPatch(2, 12);
    expect(runInspect(422)?.info?.encirclementBonusPct).toBe(45);
    // 版11の SAB 空バッファ大差分でも経過は全破棄されない
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size,
        boardHeight: size,
        dirtyCells: new ArrayBuffer(0),
        boardVersion: 11,
      },
    } as MessageEvent);
    expect(runInspect(423)?.info?.encirclementBonusPct).toBe(45);
    // 版13（所有B=1）で削除され、版14（所有A=2）へ戻っても 0% のまま
    sendVersionedFallbackPatch(1, 13);
    sendVersionedFallbackPatch(2, 14);
    expect(runInspect(424)?.info?.encirclementBonusPct ?? 0).toBe(0);
    mockSelf.onmessage!({
      data: { type: 'advanceEncirclementTicks', boardVersion: 15, contentId: 7 },
    } as MessageEvent);
    expect(mockSelf.postMessage).toHaveBeenCalledWith({ type: 'encirclementTicksMissing', contentId: 7 });
  });

  it('inspect が海越え沿岸奪取の中核距離を最寄り自領土沿岸経由の合計距離で計算する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 35;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    // 本土: (1..=10, 18..=22), 敵島: (20..=24, 18..=22)
    for (let y = 18; y <= 22; y++) {
      for (let x = 1; x <= 10; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
      for (let x = 20; x <= 24; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setBoardCell(raw, size, 20, 20, { terrain: 1, factionId: 2, layers: 1 });
    setBoardCell(raw, size, 22, 20, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    for (let x = 2; x <= 10; x++) {
      setBoardCell(raw, size, x, 20, { terrain: 1, factionId: 1, layers: 1, isCore: x === 2 });
    }

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.slice().buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 501,
        x: 20,
        y: 20,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 1,
        warFactionIds: [2],
        canDeclareWar: true,
        canRecolor: true,
        phase: 'active',
        costConfig: {
          claim_cost: 1,
          reinforce_cost: 1,
          enemy_normal_multiplier: 1.0,
          enemy_core_multiplier: 2.0,
          core_distance_threshold: 10,
          core_distance_step: 5,
          core_distance_rate: 1,
          encirclement_attack_discount_pct: 0,
        },
      },
    } as MessageEvent);

    const call = mockSelf.postMessage.mock.calls.find((c) => c[0]?.requestId === 501);
    expect(call?.[0]?.info).toMatchObject({
      canExecute: true,
      isEnclave: true,
      coreDistance: 18,
      coreDistanceAddedAp: 2,
      costAp: 3,
    });
  });

  it('inspect は包囲された通常マスだけを割引し中核は通常コストを返す', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    // 勢力2の包囲10層通常マス (5, 5)（周囲8近傍を勢力1で包囲）
    for (let dy = -1; dy <= 1; dy++) {
      for (let dx = -1; dx <= 1; dx++) {
        if (dx === 0 && dy === 0) continue;
        setBoardCell(raw, size, 5 + dx, 5 + dy, {
          terrain: 1,
          factionId: 1,
          layers: 1,
          isCore: dx === -1 && dy === -1,
        });
      }
    }
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 2, layers: 10, isCore: false });
    // 勢力2の非包囲中核マス (7, 5)（勢力1の (6, 5) に隣接、5層×中核倍率1.5 → 8 AP）
    setBoardCell(raw, size, 7, 5, { terrain: 1, factionId: 2, layers: 5, isCore: true });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    // 10 AP から包囲で45%割引
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 402,
        slot: 'hover',
        x: 5,
        y: 5,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [2],
        allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
        canDeclareWar: true,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);
    const resEnc = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'inspectResult' && c[0]?.requestId === 402
    );
    expect(resEnc?.[0].info?.costAp).toBe(6);
    expect(resEnc?.[0].info?.costBeforeDiscount).toBe(10);
    expect(resEnc?.[0].info?.encirclementBonusPct).toBe(45);

    // 中核は8 AP
    mockSelf.onmessage!({
      data: {
        type: 'inspect',
        requestId: 403,
        slot: 'hover',
        x: 7,
        y: 5,
        myFactionId: 1,
        mode: 0,
        selectedColorId: 2,
        warFactionIds: [2],
        allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
        canDeclareWar: true,
        canRecolor: false,
        phase: 'active',
      },
    } as MessageEvent);
    const resCore = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'inspectResult' && c[0]?.requestId === 403
    );
    expect(resCore?.[0].info?.costAp).toBe(8);
    expect(resCore?.[0].info?.costBeforeDiscount).toBeUndefined();
    expect(resCore?.[0].info?.encirclementBonusPct).toBeUndefined();
  });

  it('海沿い敵クラスタの inspect 後に patchFallback で対岸へ敵中核が追加されると発進港キャッシュを無効化し非包囲へ切り替わる', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1, factionId: 0 });
      }
    }
    // 沿岸の敵占領地 (5, 3) の陸側5近傍を勢力1で包囲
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

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    const sendInspect = (requestId: number) => {
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
    };

    // 初回: 対岸に勢力2の中核がないため包囲ボーナス適用（7 AP）
    sendInspect(501);
    const res1 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res1?.[0].requestId).toBe(501);
    expect(res1?.[0].info?.costAp).toBe(6);
    expect(res1?.[0].info?.encirclementBonusPct).toBe(45);

    // patchFallback で対岸 (5, 1) に勢力2の中核を追加（発進港となり海上補給線が通る）
    const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const view = new DataView(patchBuf);
    view.setUint16(0, 5, true);
    view.setUint16(2, 1, true);
    const cellBytes = new Uint8Array(CELL_BYTES);
    setBoardCell(cellBytes, 1, 0, 0, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    new Uint8Array(patchBuf, 4, CELL_BYTES).set(cellBytes);
    mockSelf.onmessage!({
      data: {
        type: 'patchFallback',
        boardWidth: size, boardHeight: size,
        count: 1,
        patchBytes: patchBuf,
      },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    sendInspect(502);
    const res2 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res2?.[0].requestId).toBe(502);
    expect(res2?.[0].info?.costAp).toBe(10);
    expect(res2?.[0].info?.encirclementBonusPct).toBeUndefined();
  });

  it('SAB で海沿い敵クラスタの inspect 後に patchSabDirty で対岸へ敵中核が追加されると発進港キャッシュを無効化し非包囲へ切り替わる', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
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

    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    const sendInspect = (requestId: number) => {
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
    };

    sendInspect(601);
    const res1 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res1?.[0].requestId).toBe(601);
    expect(res1?.[0].info?.costAp).toBe(6);
    expect(res1?.[0].info?.encirclementBonusPct).toBe(45);

    // SAB 側へ対岸 (5, 1) に勢力2の中核を追加し patchSabDirty（12Bレコード）を送信
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    ctrl[0] = 4;
    const dirtyBuf = new ArrayBuffer(12);
    const dirtyView = new DataView(dirtyBuf);
    dirtyView.setUint16(0, 5, true);
    dirtyView.setUint16(2, 1, true);
    const cellBytes = new Uint8Array(CELL_BYTES);
    setBoardCell(cellBytes, 1, 0, 0, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    new Uint8Array(dirtyBuf, 4, CELL_BYTES).set(cellBytes);
    mockSelf.onmessage!({
      data: {
        type: 'patchSabDirty',
        boardWidth: size, boardHeight: size,
        writtenSeq: 4,
        dirtyCells: dirtyBuf,
      },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    sendInspect(602);
    const res2 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res2?.[0].requestId).toBe(602);
    expect(res2?.[0].info?.costAp).toBe(10);
    expect(res2?.[0].info?.encirclementBonusPct).toBeUndefined();
  });

  it('SAB で invalidateSabCache(resetTerrain: true) により同サイズ再スナップショット時の海域キャッシュを破棄する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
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
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });

    const ctrl = new Int32Array(new ArrayBuffer(16));
    ctrl[0] = 2;

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        ctrlBuffer: ctrl.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    const sendInspect = (requestId: number) => {
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
    };

    // 初回: y=2 の単一海域を通じて (5, 1) と連結しているため非包囲
    sendInspect(701);
    const res1 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res1?.[0].requestId).toBe(701);
    expect(res1?.[0].info?.costAp).toBe(10);
    expect(res1?.[0].info?.encirclementBonusPct).toBeUndefined();

    // 同サイズの新マップへ切り替わった想定で地形を変更（(5,2) を1マスの孤立海域にし、別海域側に勢力2の中核を配置）
    setBoardCell(raw, size, 4, 2, { terrain: 1, factionId: 1, layers: 1, isCore: false });
    setBoardCell(raw, size, 6, 2, { terrain: 1, factionId: 1, layers: 1, isCore: false });
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 1, layers: 1, isCore: false });
    setBoardCell(raw, size, 8, 1, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    ctrl[0] = 4;

    mockSelf.onmessage!({
      data: { type: 'invalidateSabCache', resetTerrain: true },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    sendInspect(702);
    const res2 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res2?.[0].requestId).toBe(702);
    expect(res2?.[0].info?.costAp).toBe(6);
    expect(res2?.[0].info?.encirclementBonusPct).toBe(45);
  });

  it('別チャンクの敵中核が消えると、一括塗りでの滅亡と連結昇格の予測も変わる', async () => {
    const size = 100;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    setBoardCell(raw, size, 1, 5, { factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 2, 5, { factionId: 2, layers: 1, isCore: true });
    setBoardCell(raw, size, 3, 5, { oldCoreFaction: 1, oldCoreTtl: 5 });
    setBoardCell(raw, size, 60, 5, { factionId: 2, layers: 1, isCore: true });
    const { mockSelf } = await setupLogicWorker(size, raw);
    const plan = () => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({ data: {
        type: 'planMultiSelect', requestId: 1, cells: [{ x: 2, y: 5 }, { x: 3, y: 5 }],
        myFactionId: 1, isLoggedIn: true, mode: 0, selectedColorId: 1, warFactionIds: [2],
        canDeclareWar: true, canRecolor: true, phase: 'active', availableAp: 10, initialCoreRemaining: 1,
      } } as MessageEvent);
      const result = mockSelf.postMessage.mock.calls.find((c) => c[0].type === 'multiSelectPlanResult');
      return result![0].plan.executable[1].expectedNewCoreCoords;
    };
    expect(plan()).toEqual([{ x: 3, y: 5 }]);

    const patchBytes = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const view = new DataView(patchBytes);
    view.setUint16(0, 60, true);
    view.setUint16(2, 5, true);
    setBoardCell(new Uint8Array(patchBytes, 4), 1, 0, 0, { factionId: 0 });
    mockSelf.onmessage!({ data: {
      type: 'patchFallback', boardWidth: size, boardHeight: size, count: 1, patchBytes,
    } } as MessageEvent);
    expect(plan()).toEqual([{ x: 3, y: 5 }, { x: 2, y: 5 }]);
  });

  it('planMultiSelect で包囲見積キャッシュを共有し patchFallback 後は発進港キャッシュを無効化して再計算する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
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

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    const sendPlan = (requestId: number) => {
      mockSelf.onmessage!({
        data: {
          type: 'planMultiSelect',
          requestId,
          cells: [{ x: 5, y: 3, colorId: null }],
          myFactionId: 1,
          isLoggedIn: true,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
          availableAp: 20,
        },
      } as MessageEvent);
    };

    sendPlan(801);
    const planRes1 = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'multiSelectPlanResult'
    );
    expect(planRes1?.[0].requestId).toBe(801);
    expect(planRes1?.[0].plan?.executable?.[0]?.costAp).toBe(6);
    expect(planRes1?.[0].plan?.executable?.[0]?.encirclementBonusPct).toBe(45);

    // patchFallback で対岸 (5, 1) に勢力2の中核を追加し、共有キャッシュの発進港が無効化されることを検証
    const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const view = new DataView(patchBuf);
    view.setUint16(0, 5, true);
    view.setUint16(2, 1, true);
    const cellBytes = new Uint8Array(CELL_BYTES);
    setBoardCell(cellBytes, 1, 0, 0, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    new Uint8Array(patchBuf, 4, CELL_BYTES).set(cellBytes);
    mockSelf.onmessage!({
      data: {
        type: 'patchFallback',
        boardWidth: size, boardHeight: size,
        count: 1,
        patchBytes: patchBuf,
      },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    sendPlan(802);
    const planRes2 = mockSelf.postMessage.mock.calls.find(
      (c) => c[0]?.type === 'multiSelectPlanResult'
    );
    expect(planRes2?.[0].requestId).toBe(802);
    expect(planRes2?.[0].plan?.executable?.[0]?.costAp).toBe(10);
    expect(planRes2?.[0].plan?.executable?.[0]?.encirclementBonusPct).toBeUndefined();
  });

  it('inspect で同一海域の敵沿岸マスを海越え飛び地として実行可能判定し、沿岸喪失パッチ後は不可へ切り替わる', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1, factionId: 0 });
      }
    }
    // 勢力1は北岸 (5, 1) に沿岸領土を持ち、勢力2は南岸 (5, 3) に非隣接の沿岸領土を持つ
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 5, 3, { terrain: 1, factionId: 2, layers: 1, isCore: false });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);
    mockSelf.postMessage.mockClear();

    const sendInspect = (requestId: number) => {
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2],
          allWarPairs: [[1, 2]],
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
    };

    sendInspect(901);
    const res1 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res1?.[0].requestId).toBe(901);
    expect(res1?.[0].info?.canExecute).toBe(true);
    expect(res1?.[0].info?.isEnclave).toBe(true);
    expect(res1?.[0].info?.blockedReason).toBe('');

    // 勢力1の沿岸マス (5, 1) を中立へ戻すパッチを適用し、coastalSeasByFaction キャッシュ破棄を検証
    const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const view = new DataView(patchBuf);
    view.setUint16(0, 5, true);
    view.setUint16(2, 1, true);
    const cellBytes = new Uint8Array(CELL_BYTES);
    setBoardCell(cellBytes, 1, 0, 0, { terrain: 1, factionId: 0, layers: 0, isCore: false });
    new Uint8Array(patchBuf, 4, CELL_BYTES).set(cellBytes);
    mockSelf.onmessage!({
      data: {
        type: 'patchFallback',
        boardWidth: size, boardHeight: size,
        count: 1,
        patchBytes: patchBuf,
      },
    } as MessageEvent);

    mockSelf.postMessage.mockClear();
    sendInspect(902);
    const res2 = mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult');
    expect(res2?.[0].requestId).toBe(902);
    expect(res2?.[0].info?.canExecute).toBe(false);
    expect(res2?.[0].info?.isEnclave).toBe(false);
    expect(res2?.[0].info?.blockedReason).toContain('同じ海域の沿岸同士');
  });

  it('SAB更新後、対象と近傍は変えず離れた最後の港だけ失った状態を差分通知前に照会すると selected・pendingWar は再確認して不可になり通常 hover はキャッシュを維持する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const sabRaw = new SharedArrayBuffer(size * size * CELL_BYTES);
    const sabCtrl = new SharedArrayBuffer(16);
    const raw = new Uint8Array(sabRaw);
    const ctrl = new Int32Array(sabCtrl);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1, factionId: 0 });
      }
    }
    // 勢力1は離れた北岸 (1, 1) に最後の港を1つだけ持ち、勢力2は南岸 (10, 3) に非隣接の沿岸領土を持つ
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 10, 3, { terrain: 1, factionId: 2, layers: 1, isCore: false });
    Atomics.store(ctrl, 0, 2);

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size,
        boardHeight: size,
        rawCellsBuffer: sabRaw,
        ctrlBuffer: sabCtrl,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const runInspect = (requestId: number, slot: 'hover' | 'selected' | 'pendingWar', warFactionIds: number[] = [2]) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot,
          x: 10,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds,
          allWarPairs: warFactionIds.length > 0 ? [[1, 2]] : [],
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult')?.[0];
    };

    // 1. 初期状態（港あり）をキャッシュへ確立
    const initHover = runInspect(951, 'hover');
    expect(initHover?.info?.canExecute).toBe(true);
    expect(initHover?.info?.isEnclave).toBe(true);

    // 2. SAB 上で対象 (10, 3) とその近傍は一切変えず、離れた最後の港 (1, 1) だけ失う（patchSabDirty 未到着）
    Atomics.store(ctrl, 0, 3);
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0, layers: 0, isCore: false });
    Atomics.store(ctrl, 0, 4);

    // 通常 hover は高速化のため直近キャッシュを再利用する
    const staleHover = runInspect(952, 'hover');
    expect(staleHover?.info?.canExecute).toBe(true);

    // selected は SAB の世代進行を検知して最新確定版で港を再確認し不可とする
    const freshSelected = runInspect(953, 'selected');
    expect(freshSelected?.info?.canExecute).toBe(false);
    expect(freshSelected?.info?.isEnclave).toBe(false);
    expect(freshSelected?.info?.blockedReason).toContain('同じ海域の沿岸同士');

    // 再び港を復元→再度喪失し、pendingWar でも同様に最新確定版で不可・開戦確認不要になることを検証
    Atomics.store(ctrl, 0, 5);
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    Atomics.store(ctrl, 0, 6);
    expect(runInspect(954, 'selected', [])?.info?.needsWarConfirm).toBe(true);

    Atomics.store(ctrl, 0, 7);
    setBoardCell(raw, size, 1, 1, { terrain: 1, factionId: 0, layers: 0, isCore: false });
    Atomics.store(ctrl, 0, 8);
    const freshPendingWar = runInspect(955, 'pendingWar', []);
    expect(freshPendingWar?.info?.canExecute).toBe(false);
    expect(freshPendingWar?.info?.needsWarConfirm).toBe(false);
  });

  it('SABモードで直近キャッシュ後に敵マスの層数・中核が更新されてもinspectCellが最新値を返す', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 10;
    const sabRaw = new SharedArrayBuffer(size * size * CELL_BYTES);
    const sabCtrl = new SharedArrayBuffer(16);
    const raw = new Uint8Array(sabRaw);
    const ctrl = new Int32Array(sabCtrl);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setBoardCell(raw, size, 3, 5, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 4, 5, { terrain: 1, factionId: 1, layers: 1, isCore: false });
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 2, layers: 1, isCore: false });
    Atomics.store(ctrl, 0, 2);

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size, boardHeight: size,
        rawCellsBuffer: sabRaw,
        ctrlBuffer: sabCtrl,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const runInspect = (requestId: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          x: 5,
          y: 5,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 1,
          warFactionIds: [2],
          canDeclareWar: true,
          canRecolor: true,
          phase: 'active',
          costConfig: {
            claim_cost: 2,
            reinforce_cost: 2,
            enemy_normal_multiplier: 1.0,
            enemy_core_multiplier: 3.0,
            core_distance_threshold: 10,
            core_distance_step: 10,
            core_distance_rate: 1.0,
            encirclement_attack_discount_pct: 0,
          },
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult')?.[0];
    };

    // 1回目で cachedSnapshot (seq=2) が作られる
    const first = runInspect(910);
    expect(first?.info?.layers).toBe(1);
    expect(first?.info?.isCore).toBe(false);
    expect(first?.info?.costAp).toBe(2);

    // 敵マス (5,5) が 4層中核に更新され seq=4 (差<=16なので cachedSnapshot 再利用対象) になる
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 2, layers: 4, isCore: true });
    Atomics.store(ctrl, 0, 4);

    // 古い cachedSnapshot に巻き戻らず、最新の 4層中核コスト (4 * 2 * 3 = 24) を返すこと
    const second = runInspect(911);
    expect(second?.info?.layers).toBe(4);
    expect(second?.info?.isCore).toBe(true);
    expect(second?.info?.costAp).toBe(24);
  });

  it('長方形盤面 (12x6) で x >= boardHeight の inspect と高さ範囲外ガードが正しく動作する', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const bw = 12;
    const bh = 6;
    const raw = new Uint8Array(bw * bh * CELL_BYTES);
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        setBoardCell(raw, bw, x, y, { terrain: 1, factionId: 0 });
      }
    }
    setBoardCell(raw, bw, 9, 5, { terrain: 1, factionId: 1, layers: 1, isCore: true });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: bw,
        boardHeight: bh,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const runInspect = (requestId: number, x: number, y: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          x,
          y,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 1,
          warFactionIds: [],
          canDeclareWar: true,
          canRecolor: true,
          phase: 'active',
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.requestId === requestId)?.[0];
    };

    expect(runInspect(920, 10, 5)?.info).toMatchObject({ x: 10, y: 5, canExecute: true, isEnclave: false });
    expect(runInspect(921, 10, 6)?.info).toBeNull();
  });

  it('参戦同盟の海上補給が inspect と planMultiSelect の包囲割引に反映され、同盟離脱・発進港喪失後に再判定される', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        // y=2 のみ海(0)
        setBoardCell(raw, size, x, y, { terrain: y === 2 ? 0 : 1, factionId: 0 });
      }
    }
    // 勢力1の中核 (1,6) と、勢力2の沿岸橋頭堡 (5,3) を陸側から包囲する勢力1マス群
    setBoardCell(raw, size, 1, 6, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    for (let y = 3; y <= 4; y++) {
      for (let x = 4; x <= 6; x++) {
        setBoardCell(raw, size, x, y, {
          terrain: 1,
          factionId: 1,
          layers: 1,
          isCore: x === 4 && y === 4,
        });
      }
    }
    // 勢力2の沿岸10層占領地 (5,3)（通常 10 AP、包囲 -45% で 6 AP）
    setBoardCell(raw, size, 5, 3, { terrain: 1, factionId: 2, layers: 10 });
    setBoardCell(raw, size, 10, 10, { terrain: 1, factionId: 2, layers: 1, isCore: true });
    // 対岸 (5,1) に参戦同盟・勢力3の発進港（中核）
    setBoardCell(raw, size, 5, 1, { terrain: 1, factionId: 3, layers: 1, isCore: true });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size,
        boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const setSupply = (support?: Record<string, readonly number[]>) => {
      mockSelf.onmessage!({ data: { type: 'setSeaSupplySupport', support } } as MessageEvent);
    };
    const runInspect = (requestId: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 5,
          y: 3,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2, 3],
          allWarPairs: [
            [1, 2],
            [1, 3],
          ],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult')?.[0];
    };

    const runPlan = (requestId: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'planMultiSelect',
          requestId,
          cells: [{ x: 5, y: 3 }],
          myFactionId: 1,
          isLoggedIn: true,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [2, 3],
          allWarPairs: [
            [1, 2],
            [1, 3],
          ],
          encirclementCaptureTicks: 0,
          canDeclareWar: true,
          canRecolor: false,
          phase: 'active',
          availableAp: 100,
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'multiSelectPlanResult')?.[0];
    };

    const allySupply = { '2:1': [2, 3] };

    // 1. 参戦同盟あり・発進港あり: inspect / planMultiSelect ともに割引なし (10 AP)
    setSupply(allySupply);
    const insp1 = runInspect(930);
    expect(insp1?.info?.costAp).toBe(10);
    expect(insp1?.info?.encirclementBonusPct).toBeUndefined();
    const plan1 = runPlan(931);
    expect(plan1?.plan?.executable?.[0]?.costAp).toBe(10);
    expect(plan1?.plan?.executable?.[0]?.encirclementBonusPct).toBeUndefined();

    // 2. 同盟離脱 (seaSupplySupport なし): inspect / planMultiSelect ともに包囲割引 (-45% = 6 AP)
    setSupply();
    expect(runInspect(933)?.info).toMatchObject({
      costAp: 6,
      costBeforeDiscount: 10,
      encirclementBonusPct: 45,
    });
    const plan2 = runPlan(934);
    expect(plan2?.plan?.executable?.[0]?.costAp).toBe(6);
    expect(plan2?.plan?.executable?.[0]?.encirclementBonusPct).toBe(45);

    // 3. 発進港喪失パッチ適用: seaSupplySupport があってもキャッシュ無効化され包囲割引 (6 AP)
    const patchCell = new Uint8Array(CELL_BYTES);
    setBoardCell(patchCell, 1, 0, 0, { terrain: 1, factionId: 0, layers: 0, isCore: false });
    const patchBuf = new ArrayBuffer(FALLBACK_PATCH_STRIDE);
    const dv = new DataView(patchBuf);
    dv.setUint16(0, 5, true);
    dv.setUint16(2, 1, true);
    new Uint8Array(patchBuf, 4, CELL_BYTES).set(patchCell);
    mockSelf.onmessage!({
      data: {
        type: 'patchFallback',
        boardWidth: size,
        boardHeight: size,
        count: 1,
        patchBytes: patchBuf,
      },
    } as MessageEvent);

    setSupply(allySupply);
    expect(runInspect(936)?.info).toMatchObject({
      costAp: 6,
      costBeforeDiscount: 10,
      encirclementBonusPct: 45,
    });
    const plan3 = runPlan(937);
    expect(plan3?.plan?.executable?.[0]?.costAp).toBe(6);
    expect(plan3?.plan?.executable?.[0]?.encirclementBonusPct).toBe(45);
  });

  it('中核距離加算OFFでも孤立自領に隣接する空き地は塗れず、連結路復旧後に塗れる', async () => {
    vi.resetModules();
    const mockSelf: MockSelf = {
      postMessage: vi.fn(),
      onmessage: null,
      setTimeout: globalThis.setTimeout,
      clearTimeout: globalThis.clearTimeout,
    };
    vi.stubGlobal('self', mockSelf);
    await import('./logic.worker');

    const size = 12;
    const raw = new Uint8Array(size * size * CELL_BYTES);
    for (let y = 0; y < size; y++) {
      for (let x = 0; x < size; x++) {
        setBoardCell(raw, size, x, y, { terrain: 1, factionId: 0 });
      }
    }
    // 全陸地: 自国中核(0,0)、孤立自領(5,5)、対象の中立(6,5)
    setBoardCell(raw, size, 0, 0, { terrain: 1, factionId: 1, layers: 1, isCore: true });
    setBoardCell(raw, size, 5, 5, { terrain: 1, factionId: 1, layers: 1, isCore: false });

    mockSelf.onmessage!({
      data: {
        type: 'init',
        boardWidth: size,
        boardHeight: size,
        rawCellsBuffer: raw.buffer,
        skipInitialLabels: true,
      },
    } as MessageEvent);

    const runInspect = (requestId: number) => {
      mockSelf.postMessage.mockClear();
      mockSelf.onmessage!({
        data: {
          type: 'inspect',
          requestId,
          slot: 'hover',
          x: 6,
          y: 5,
          myFactionId: 1,
          mode: 0,
          selectedColorId: 2,
          warFactionIds: [],
          canDeclareWar: false,
          canRecolor: false,
          phase: 'active',
          costConfig: { ...DEFAULT_COST_CONFIG, core_distance_rate: 0 },
        },
      } as MessageEvent);
      return mockSelf.postMessage.mock.calls.find((c) => c[0]?.type === 'inspectResult')?.[0];
    };

    // 1. 距離加算0でも孤立自領(5,5)隣接の中立(6,5)は塗り不可
    const blocked = runInspect(950);
    expect(blocked?.info?.canExecute).toBe(false);
    expect(blocked?.info?.blockedReason).toContain('海上補給');

    // 2. (1,1),(2,2),(3,3),(4,4) を自領で繋いで補給復旧すると塗り可（距離加算0のまま costAp=claim_cost）
    const coords = [
      [1, 1],
      [2, 2],
      [3, 3],
      [4, 4],
    ];
    const patchBuf = new ArrayBuffer(coords.length * FALLBACK_PATCH_STRIDE);
    const dv = new DataView(patchBuf);
    coords.forEach(([px, py], i) => {
      const off = i * FALLBACK_PATCH_STRIDE;
      dv.setUint16(off, px, true);
      dv.setUint16(off + 2, py, true);
      const cell = new Uint8Array(CELL_BYTES);
      setBoardCell(cell, 1, 0, 0, { terrain: 1, factionId: 1, layers: 1, isCore: false });
      new Uint8Array(patchBuf, off + 4, CELL_BYTES).set(cell);
    });
    mockSelf.onmessage!({
      data: {
        type: 'patchFallback',
        boardWidth: size,
        boardHeight: size,
        count: coords.length,
        patchBytes: patchBuf,
      },
    } as MessageEvent);

    const restored = runInspect(951);
    expect(restored?.info?.canExecute).toBe(true);
    expect(restored?.info?.costAp).toBe(DEFAULT_COST_CONFIG.claim_cost);
    expect(restored?.info?.coreDistanceAddedAp).toBe(0);
  });
});

async function setupSplitPlan() {
  const raw = new Uint8Array(100 * 100 * CELL_BYTES);
  const cells = new Int32Array(5000*3);
  for (let k=0; k<5000; k++) {
    setBoardCell(raw,100,k%100,Math.floor(k/100),{});
    cells.set([k%100,Math.floor(k/100),-2],k*3);
  }
  setBoardCell(raw,100,0,50,{ factionId:1, isCore:true, layers:1 });
  const { mockSelf } = await setupLogicWorker(100,raw);
  const send = (data:object) => mockSelf.onmessage!({ data } as MessageEvent);
  const request = { type:'planMultiSelect', cells, mode:0, myFactionId:1, isLoggedIn:true,
    phase:'active', selectedColorId:1, warFactionIds:[], availableAp:0, canDeclareWar:true };
  return { raw, mockSelf, send, request };
}

it.each(['cancelMultiSelectPlan', 'init'] as const)(
  '%s 単独で両ポートを解放し、配送済みの旧通知を無効にする', async type => {
    vi.useFakeTimers();
    try {
      const { raw, mockSelf, send, request } = await setupSplitPlan();
      const pending: Array<() => void> = [];
      const channels: TestChannel[] = [];
      class TestChannel {
        port1 = { close: vi.fn(), onmessage: null as (() => void) | null };
        port2 = { close: vi.fn(), postMessage: vi.fn(() => pending.push(this.port1.onmessage!)) };
        constructor() { channels.push(this); }
      }
      Object.assign(mockSelf, { MessageChannel: TestChannel });
      send({ ...request, requestId: 1 });
      vi.advanceTimersToNextTimer();
      expect(pending).toHaveLength(1);
      const deliverOld = pending.shift()!;
      const old = channels[0];
      send(type === 'init'
        ? { type, boardWidth: 100, boardHeight: 100, rawCellsBuffer: raw.buffer, skipInitialLabels: true }
        : { type });

      // 次の要求が後始末を代行する前に、解除前のハンドラを呼ぶ。
      deliverOld();
      expect(old.port1.onmessage).toBeNull();
      expect(old.port1.close).toHaveBeenCalledTimes(1);
      expect(old.port2.close).toHaveBeenCalledTimes(1);
      expect(old.port2.postMessage).toHaveBeenCalledTimes(1);
      expect(pending).toHaveLength(0);
      expect(vi.getTimerCount()).toBe(0);
      expect(mockSelf.postMessage).not.toHaveBeenCalled();

      send({ ...request, requestId: 2 });
      vi.advanceTimersToNextTimer();
      expect(channels).toHaveLength(2);
      for (let i = 0; pending.length && i < 100; i++) pending.shift()!();
      expect(pending).toHaveLength(0);
      expect(mockSelf.postMessage).toHaveBeenCalledTimes(1);
      const [result] = mockSelf.postMessage.mock.calls[0];
      expect(result).toMatchObject({ type: 'multiSelectPlanResult', requestId: 2 });
      expect(result.plan.executable).toHaveLength(5000);
    } finally {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  }
);

it.each(['timer', 'channel', 'constructorError', 'sendError'])(
  '分割見積中の取消・新規要求・再初期化は旧世代の継続を破棄する %s', async mode => {
  vi.useFakeTimers();
  try {
    const { raw, mockSelf, send, request } = await setupSplitPlan();
    const pending: Array<() => void> = [];
    const close = vi.fn();
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    let created = 0;
    if (mode !== 'timer') {
      Object.assign(mockSelf, { MessageChannel: class {
        port1 = { close, onmessage: null as (() => void) | null };
        port2 = { close, postMessage: () => {
          pending.push(this.port1.onmessage!);
          if (mode === 'sendError') throw Error('send');
        } };
        constructor() {
          created++;
          if (mode === 'constructorError') throw Error('constructor');
        }
      } });
    }
    if (mode.endsWith('Error')) {
      send({ ...request, requestId:0 });
      vi.runAllTimers();
      expect(mockSelf.postMessage).toHaveBeenCalledTimes(1);
      expect(mockSelf.postMessage.mock.calls[0][0]).toMatchObject({
        type:'multiSelectPlanResult', requestId:0, plan:{ executable:expect.any(Array) },
      });
      expect(mockSelf.postMessage.mock.calls[0][0].plan.executable).toHaveLength(5000);
      mockSelf.postMessage.mockClear();
    }
    send({ ...request, requestId:1 });
    vi.advanceTimersToNextTimer();
    if (mode === 'channel') {
      expect(pending).toHaveLength(1);
      expect(vi.getTimerCount()).toBe(0);
    } else expect(vi.getTimerCount()).toBeGreaterThan(0);
    send({ type:'cancelMultiSelectPlan' });
    vi.runAllTimers();
    send({ ...request, requestId:2 });
    vi.advanceTimersToNextTimer();
    send({ ...request, requestId:3 });
    vi.advanceTimersToNextTimer();
    send({ type:'init', boardWidth:100, boardHeight:100, rawCellsBuffer:raw.buffer, skipInitialLabels:true });
    send({ ...request, requestId:4 });
    vi.runAllTimers();
    // 古いポートの通知も順に取り出し、新計画だけが継続することを確認する。
    if (mode === 'channel') {
      expect(pending).toHaveLength(4);
      pending.splice(0, 3).forEach(deliver => deliver());
      expect(pending).toHaveLength(1);
    }
    for (let i = 0; pending.length && i < 100; i++) pending.shift()!();
    expect(pending).toHaveLength(0);
    expect(created).toBe(mode === 'channel' ? 4 : mode === 'timer' ? 0 : 1);
    expect(close).toHaveBeenCalledTimes(mode === 'channel' ? 8 : mode === 'sendError' ? 2 : 0);
    expect(warn).toHaveBeenCalledTimes(mode.endsWith('Error') ? 1 : 0);
    const results = mockSelf.postMessage.mock.calls.map(c => c[0]).filter(m => m.type === 'multiSelectPlanResult');
    expect(results.map(r => r.requestId)).toEqual([4]);
    expect(results[0].plan.executable).toHaveLength(5000);
  } finally {
    vi.restoreAllMocks();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

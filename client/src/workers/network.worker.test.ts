import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  CELL_BYTES,
  CELL_DIFF_HEADER_BYTES,
  MAX_LAYERS,
  OP_CLIENT_PING,
  OP_SERVER_ACTION_RESULT,
  OP_SERVER_EVENT_JSON,
  OP_SERVER_CELL_DIFF,
  OP_SERVER_DEV_DIFF,
  DEV_DIFF_HEADER_BYTES,
  OP_SERVER_PONG,
  OP_SERVER_TICK_SYNC,
} from '../shared/protocol';
import { beginResyncState, NetworkSyncState, shouldBufferIncomingDiff } from './network.worker';
import { createNetWorkerMessageHandler } from '../ui/hooks/gameWorkers/netWorkerHandler';
import type { NetWorkerHandlerDeps } from '../ui/hooks/gameWorkers/netWorkerHandler';
import type { WsSessionIdentityState } from '../ui/hooks/gameWorkers/types';

function buildCellDiffFrame(
  boardVersion: bigint,
  cells: Array<{ x: number; y: number; colorId: number; factionId: number; flags?: number; layers?: number }>
): ArrayBuffer {
  const buf = new ArrayBuffer(CELL_DIFF_HEADER_BYTES + cells.length * 12);
  const view = new DataView(buf);
  const bytes = new Uint8Array(buf);
  bytes[0] = OP_SERVER_CELL_DIFF;
  view.setBigUint64(1, boardVersion, true);
  view.setUint32(9, cells.length, true);
  let offset = CELL_DIFF_HEADER_BYTES;
  for (const c of cells) {
    view.setUint16(offset, c.x, true);
    view.setUint16(offset + 2, c.y, true);
    bytes[offset + 4] = 1; // land
    bytes[offset + 5] = c.colorId;
    bytes[offset + 6] = c.layers ?? 1;
    bytes[offset + 7] = c.flags ?? 0;
    bytes[offset + 8] = c.factionId & 0xff;
    bytes[offset + 9] = (c.factionId >> 8) & 0xff;
    offset += 12;
  }
  return buf;
}

describe('network.worker resync state transitions', () => {
  it('resync_required 時はスナップショット再取得前に bufferReady と lastDiffVersion をリセットし後続差分を保留させる', () => {
    const syncState: NetworkSyncState = {
      bufferReady: true,
      isFetchingSnapshot: false,
      lastDiffVersion: 42n,
    };

    expect(shouldBufferIncomingDiff(syncState)).toBe(false);

    beginResyncState(syncState);
    expect(syncState.bufferReady).toBe(false);
    expect(syncState.lastDiffVersion).toBeNull();
    expect(shouldBufferIncomingDiff(syncState)).toBe(true);

    // スナップショット取得完了後に bufferReady が復元された後でも、取得中フラグが立っていれば保留継続する
    syncState.bufferReady = true;
    syncState.isFetchingSnapshot = true;
    expect(shouldBufferIncomingDiff(syncState)).toBe(true);

    syncState.isFetchingSnapshot = false;
    expect(shouldBufferIncomingDiff(syncState)).toBe(false);
  });
});

interface MockSocket {
  binaryType: string;
  readyState: number;
  onopen: (() => void) | null;
  onmessage: ((ev: MessageEvent) => void) | null;
  onerror: (() => void) | null;
  onclose: (() => void) | null;
  send: ReturnType<typeof vi.fn>;
  close: ReturnType<typeof vi.fn>;
}

async function setupWorkerEnv(
  fetchMock: ReturnType<typeof vi.fn>,
  opts?: { initialReadyState?: number }
) {
  vi.resetModules();
  const posted: unknown[] = [];
  const mockSelf = {
    postMessage: vi.fn((msg: unknown) => {
      posted.push(msg);
    }),
    onmessage: null as ((ev: MessageEvent) => void) | null,
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  };
  let activeSocket: MockSocket | null = null;
  const sockets: MockSocket[] = [];
  const defaultReadyState = opts?.initialReadyState ?? 1;
  class MockWebSocket implements MockSocket {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    binaryType = 'arraybuffer';
    readyState = defaultReadyState;
    onopen: (() => void) | null = null;
    onmessage: ((ev: MessageEvent) => void) | null = null;
    onerror: (() => void) | null = null;
    onclose: (() => void) | null = null;
    send = vi.fn();
    close = vi.fn();
    constructor(_url: string) {
      activeSocket = this;
      sockets.push(this);
    }
  }
  vi.stubGlobal('self', mockSelf);
  vi.stubGlobal('WebSocket', MockWebSocket);
  vi.stubGlobal('fetch', fetchMock);
  await import('./network.worker');
  return {
    posted,
    mockSelf,
    getSocket: () => activeSocket,
    sockets,
  };
}

function sendInitialTick(socket: MockSocket) {
  const frame = new Uint8Array(26);
  frame[0] = OP_SERVER_TICK_SYNC;
  socket.onmessage!({ data: frame.buffer } as MessageEvent);
}

describe('network.worker snapshot & cell diff sync', () => {
  it.each([true, false])('地理判定に旧・新領有者、中核の得失、地形を渡す SAB=%s', async sabEnabled => {
    const boardWidth = 1000, boardHeight = 500;
    const count = boardWidth * boardHeight;
    const bytes = new Uint8Array(count * CELL_BYTES);
    bytes[0] = 1;
    bytes[4] = 3;
    const fetchMock = vi.fn(async () => ({
      ok: true, status: 200,
      headers: new Headers({ 'x-snapshot-version': '1', 'x-board-width': '1000', 'x-board-height': '500' }),
      arrayBuffer: async () => bytes.buffer.slice(0),
    })) as unknown as ReturnType<typeof vi.fn>;
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({ data: {
      type: 'init', snapshotUrl: '/api/board/snapshot', wsUrl: 'ws://localhost/ws',
      boardWidth, boardHeight, sabEnabled, bufferGen: 1, wsGen: 1,
      ...(sabEnabled ? {
        rawCellsBuffer: new SharedArrayBuffer(bytes.length),
        gpuTexBuffer: new SharedArrayBuffer(count * 4), ctrlBuffer: new SharedArrayBuffer(16),
      } : {}),
    } } as MessageEvent);
    sendInitialTick(getSocket()!);
    await vi.waitFor(() => expect(posted).toContainEqual(expect.objectContaining({ type: 'snapshotReady' })));
    const send = (v: bigint, flags: number, x = 0) => {
      const frame = buildCellDiffFrame(v, [{ x, y: 0, colorId: 4, factionId: 4, flags }]);
      getSocket()!.onmessage!({ data: frame } as MessageEvent);
      return posted.at(-1);
    };
    expect(send(2n, 0)).toMatchObject({ changedFactionIds: [3, 4], hasTerrainChange: false });
    for (const msg of [send(3n, 1), send(4n, 0)]) {
      expect(msg).toMatchObject({ changedFactionIds: [4], hasFactionChange: false, hasTerrainChange: false });
    }
    expect(send(5n, 0, 1)).toMatchObject({ hasTerrainChange: true });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('スナップショット読込中のキュー再生・バージョン床判定・ギャップ検知で再同期する', async () => {
    let resolveFetch!: (res: Response) => void;
    const fetchMock = vi.fn(
      () =>
        new Promise<Response>((resolve) => {
          resolveFetch = resolve;
        })
    );
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    expect(mockSelf.onmessage).not.toBeNull();

    const size = 16;
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: size, boardHeight: size,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    expect(getSocket()).not.toBeNull();
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // スナップショット読込中に到着した差分を保留する（ver 10 は床以下、ver 11 は適用対象）
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(10n, [{ x: 1, y: 1, colorId: 3, factionId: 2 }]),
    } as MessageEvent);
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(11n, [{ x: 2, y: 2, colorId: 4, factionId: 2 }]),
    } as MessageEvent);

    const snapshotBytes = new Uint8Array(size * size * CELL_BYTES);
    resolveFetch({
      ok: true,
      status: 200,
      headers: new Headers({
        'x-snapshot-version': '10',
        'x-board-width': String(size),
        'x-board-height': String(size),
      }),
      arrayBuffer: async () => snapshotBytes.buffer,
    } as unknown as Response);

    await vi.waitFor(() => {
      expect(posted.some((m) => (m as { type?: string }).type === 'snapshotReady')).toBe(true);
    });

    // キュー再生で ver 10 はスキップされ、ver 11 のみ 1 回 dirtyRectFallback として反映される
    const initialPatches = posted.filter((m) => (m as { type?: string }).type === 'dirtyRectFallback');
    expect(initialPatches).toHaveLength(1);
    expect((initialPatches[0] as { minX: number; minY: number }).minX).toBe(2);
    expect((initialPatches[0] as { minX: number; minY: number }).minY).toBe(2);

    posted.length = 0;
    // 同一バージョン(11n)の後続チャンクは許可され、旧バージョン(10n)は無視される
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(11n, [{ x: 3, y: 2, colorId: 4, factionId: 2 }]),
    } as MessageEvent);
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(10n, [{ x: 4, y: 2, colorId: 5, factionId: 3 }]),
    } as MessageEvent);
    expect(posted.filter((m) => (m as { type?: string }).type === 'dirtyRectFallback')).toHaveLength(1);

    // バージョンギャップ(11n -> 13n)で差分適用せずスナップショット再同期を開始する
    posted.length = 0;
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(13n, [{ x: 5, y: 2, colorId: 6, factionId: 4 }]),
    } as MessageEvent);
    expect(posted.filter((m) => (m as { type?: string }).type === 'dirtyRectFallback')).toHaveLength(0);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it('sizeMismatch 時は取得済みスナップショットを退避し resizeBuffers 時に二重 fetch せず再利用する', async () => {
    const actualSize = 32;
    const snapshotBytes = new Uint8Array(actualSize * actualSize * CELL_BYTES);
    snapshotBytes[0] = 1; // land flag
    snapshotBytes[1] = 7; // colorId
    const fetchMock = vi.fn(async () => {
      return {
        ok: true,
        status: 200,
        headers: new Headers({
          'x-snapshot-version': '5',
          'x-board-width': String(actualSize),
          'x-board-height': String(actualSize),
          'x-board-generation': '9:4',
        }),
        arrayBuffer: async () => snapshotBytes.buffer,
      } as unknown as Response;
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16, boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    await vi.waitFor(() => {
      expect(
        posted.some((m) => (m as { type?: string; boardWidth?: number }).type === 'sizeMismatch')
      ).toBe(true);
    });
    expect(fetchMock).toHaveBeenCalledTimes(1);

    mockSelf.postMessage.mockImplementation((msg: unknown, transfer?: Transferable[]) => {
      posted.push(structuredClone(msg, { transfer }));
    });
    // sizeMismatch 〜 resizeBuffers の間に届いた差分も保持される
    getSocket()!.onmessage!({
      data: buildCellDiffFrame(6n, [{ x: 3, y: 4, colorId: 9, factionId: 2 }]),
    } as MessageEvent);

    posted.length = 0;
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: actualSize, boardHeight: actualSize,
        sabEnabled: false,
        bufferGen: 2,
      },
    } as MessageEvent);

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const ready = posted.find((m) => (m as { type?: string }).type === 'snapshotReady') as
      | { type: string; boardWidth: number; boardHeight: number; rawBytes: ArrayBuffer }
      | undefined;
    expect(ready?.boardWidth).toBe(actualSize);
    expect(ready).toMatchObject({ boardGeneration: '9:4' });
    expect(snapshotBytes.buffer.byteLength).toBe(0);
    expect(new Uint8Array(ready!.rawBytes)[1]).toBe(7);
    const diffs = posted.filter((m) => (m as { type?: string }).type === 'dirtyRectFallback');
    expect(diffs).toHaveLength(1);
  });

  it('スナップショット読込中の差分キューが 8192 件を超えた場合は snapshotReady を送信せず再同期を予約する', async () => {
    vi.useFakeTimers();
    let resolveFetch!: (res: Response) => void;
    const fetchMock = vi.fn(
      () =>
        new Promise<Response>((resolve) => {
          resolveFetch = resolve;
        })
    );
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    const size = 16;
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: size, boardHeight: size,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    // 8192件ちょうどまでは溢れないこと、8193件目でオーバーフローすることを確認する
    const frame = buildCellDiffFrame(2n, [{ x: 1, y: 1, colorId: 2, factionId: 1 }]);
    for (let i = 0; i <= 8192; i++) {
      getSocket()!.onmessage!({ data: frame } as MessageEvent);
    }

    const snapshotBytes = new Uint8Array(size * size * CELL_BYTES);
    resolveFetch({
      ok: true,
      status: 200,
      headers: new Headers({
        'x-snapshot-version': '1',
        'x-board-width': String(size),
        'x-board-height': String(size),
      }),
      arrayBuffer: async () => snapshotBytes.buffer,
    } as unknown as Response);

    await Promise.resolve();
    await Promise.resolve();
    expect(posted.some((m) => (m as { type?: string }).type === 'snapshotReady')).toBe(false);
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it('sizeMismatch 退避後に map_regenerated を受信した際は同サイズ resizeBuffers でも旧スナップショットを再利用しない', async () => {
    const oldSize = 32;
    const oldSnap = new Uint8Array(oldSize * oldSize * CELL_BYTES);
    oldSnap[1] = 11;
    const newSnap = new Uint8Array(oldSize * oldSize * CELL_BYTES);
    newSnap[1] = 22;

    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        headers: new Headers({
          'x-snapshot-version': '5000',
          'x-board-width': String(oldSize),
          'x-board-height': String(oldSize),
        }),
        arrayBuffer: async () => oldSnap.buffer,
      })
      .mockResolvedValueOnce({
        ok: true,
        status: 200,
        headers: new Headers({
          'x-snapshot-version': '0',
          'x-board-width': String(oldSize),
          'x-board-height': String(oldSize),
        }),
        arrayBuffer: async () => newSnap.buffer,
      });

    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    // 1) 初期サイズ 16 に対し 32 の旧スナップショットが返り stashedSnapshot へ退避される
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16, boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);
    await vi.waitFor(() => {
      expect(posted.some((m) => (m as { type?: string }).type === 'sizeMismatch')).toBe(true);
    });

    // 2) map_regenerated 受信により退避済み旧スナップショットが破棄されるべき
    const evBytes = new TextEncoder().encode(JSON.stringify({ type: 'map_regenerated', board_width: oldSize, board_height: oldSize }));
    const frame = new Uint8Array(1 + evBytes.length);
    frame[0] = 0x84; // OP_SERVER_EVENT_JSON
    frame.set(evBytes, 1);
    getSocket()!.onmessage!({ data: frame.buffer } as MessageEvent);

    // 3) 同サイズ 32 で resizeBuffers しても退避を再利用せず新規 fetch し、version 1 の差分を受け付ける
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        boardWidth: oldSize, boardHeight: oldSize,
        sabEnabled: false,
        snapshotUrl: '/api/board/snapshot',
        bufferGen: 2,
      },
    } as MessageEvent);
    await vi.waitFor(() => {
      expect(fetchMock).toHaveBeenCalledTimes(2);
    });
    await vi.waitFor(() => {
      expect(posted.some((m) => (m as { type?: string }).type === 'snapshotReady')).toBe(true);
    });
    const ready = posted.find((m) => (m as { type?: string }).type === 'snapshotReady') as {
      rawBytes: ArrayBuffer;
      assimilationRequiredTicks: number;
      maxLayers: number;
    };
    expect(new Uint8Array(ready.rawBytes)[1]).toBe(22);
    expect(ready.assimilationRequiredTicks).toBe(10);
    expect(ready.maxLayers).toBe(MAX_LAYERS);

    const diffFrame = buildCellDiffFrame(1n, [{ x: 2, y: 2, colorId: 33, factionId: 1 }]);
    getSocket()!.onmessage!({ data: diffFrame } as MessageEvent);
    expect(posted.some((m) => (m as { type?: string }).type === 'dirtyRectFallback')).toBe(true);
  });

  it('OP_SERVER_TICK_SYNC の 26 バイトフレームから u32 の tickNumber(100000) 等を正しく復号する', async () => {
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16, boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 7,
      },
    } as MessageEvent);

    const buf = new ArrayBuffer(26);
    const view = new DataView(buf);
    const bytes = new Uint8Array(buf);
    bytes[0] = OP_SERVER_TICK_SYNC;
    bytes[1] = 1; // active
    view.setUint32(2, 100000, true);
    view.setUint32(6, 95000, true);
    view.setBigInt64(10, 1700000000n, true);
    view.setBigInt64(18, 3n, true);

    getSocket()!.onmessage!({ data: buf } as MessageEvent);
    expect(posted).toContainEqual({
      type: 'tickSync',
      phase: 'active',
      tickNumber: 100000,
      ap: 95000,
      nextTickUnix: 1700000000,
      seasonId: 3,
      wsGen: 7,
      wsConnSeq: 1,
    });

    const count = posted.length;
    getSocket()!.onmessage!({ data: buf.slice(0, 24) } as MessageEvent);
    expect(posted).toHaveLength(count);
  });

  it('SAB有効時に setAssimilationReq で maxLayers を30へ変更すると gpuTex を再量子化し全盤面 dirtyRect を通知する', async () => {
    const size = 128;
    const snapshotBytes = new Uint8Array(size * size * CELL_BYTES);
    // (1,1): 15層、(2,1): 30層
    const idx15 = 1 * size + 1;
    snapshotBytes[idx15 * CELL_BYTES] = 1; // land
    snapshotBytes[idx15 * CELL_BYTES + 1] = 5;
    snapshotBytes[idx15 * CELL_BYTES + 2] = 15;
    snapshotBytes[idx15 * CELL_BYTES + 4] = 2;

    const idx30 = 1 * size + 2;
    snapshotBytes[idx30 * CELL_BYTES] = 1; // land
    snapshotBytes[idx30 * CELL_BYTES + 1] = 6;
    snapshotBytes[idx30 * CELL_BYTES + 2] = 30;
    snapshotBytes[idx30 * CELL_BYTES + 4] = 2;

    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      headers: new Headers({
        'x-snapshot-version': '1',
        'x-board-width': String(size),
        'x-board-height': String(size),
      }),
      arrayBuffer: async () => snapshotBytes.buffer.slice(0),
    })) as unknown as ReturnType<typeof vi.fn>;

    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    const rawCellsBuffer = new SharedArrayBuffer(size * size * CELL_BYTES);
    const gpuTexBuffer = new SharedArrayBuffer(size * size * 4);
    const ctrlBuffer = new SharedArrayBuffer(16);
    const gpuTex = new Uint8Array(gpuTexBuffer);

    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: size, boardHeight: size,
        sabEnabled: true,
        rawCellsBuffer,
        gpuTexBuffer,
        ctrlBuffer,
        bufferGen: 1,
        wsGen: 1,
        assimilationRequiredTicks: 10,
        maxLayers: 10,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    await vi.waitFor(() => {
      expect(posted.some((m) => (m as { type?: string }).type === 'snapshotReady')).toBe(true);
    });

    // maxLayers=10 の初期パックでは 15層・30層ともに4bit上限の15へクランプされる
    expect(gpuTex[idx15 * 4 + 1] & 0x0f).toBe(15);
    expect(gpuTex[idx30 * 4 + 1] & 0x0f).toBe(15);

    posted.length = 0;
    mockSelf.onmessage!({
      data: {
        type: 'setAssimilationReq',
        assimilationRequiredTicks: 10,
        maxLayers: 30,
      },
    } as MessageEvent);

    // maxLayers=30 への切替で 15層->8、30層->15 へ再量子化され、全盤面 dirtyRect が通知される
    expect(gpuTex[idx15 * 4 + 1] & 0x0f).toBe(8);
    expect(gpuTex[idx30 * 4 + 1] & 0x0f).toBe(15);
    expect(posted).toContainEqual({
      type: 'dirtyRect',
      boardWidth: size,
      boardHeight: size,
      bufferGen: 1,
      minX: 0,
      minY: 0,
      maxX: size - 1,
      maxY: size - 1,
      hasTerritoryLogChange: false,
      hasFactionChange: false,
      changedFactionIds: [],
      coreQuotaFactionIds: [],
      repackOnly: true,
      writtenSeq: expect.any(Number),
    });

    // Tick の通常分割サイズは部分更新し、上限超過時は全体へ戻す。
    const patchSize = (version: bigint, count: number) => {
      const cells = Array.from({ length: count }, (_, i) =>
        ({ x: i % size, y: Math.floor(i / size), colorId: 3, factionId: 1 }));
      getSocket()!.onmessage!({ data: buildCellDiffFrame(version, cells) } as MessageEvent);
      return (posted.at(-1) as { dirtyCells?: ArrayBuffer }).dirtyCells?.byteLength ?? 0;
    };
    expect([patchSize(2n, 4000), patchSize(3n, 4097)]).toEqual([48000, 0]);

    // 非中核喪失では changedFactionIds に旧所有者が入っても coreQuotaFactionIds は空
    const lostNonCore = buildCellDiffFrame(4n, [
      { x: 1, y: 0, colorId: 2, factionId: 2, flags: 0 },
    ]);
    getSocket()!.onmessage!({ data: lostNonCore } as MessageEvent);
    const lostMsg = posted.at(-1) as { changedFactionIds?: number[]; coreQuotaFactionIds?: number[] };
    expect(lostMsg.changedFactionIds).toContain(2);
    expect(lostMsg.coreQuotaFactionIds).toEqual([]);

    // 中核の新規獲得・復活からの連鎖昇格では coreQuotaFactionIds に新所有者が入る
    const gainedCore = buildCellDiffFrame(5n, [
      { x: 2, y: 0, colorId: 3, factionId: 3, flags: 1 },
    ]);
    getSocket()!.onmessage!({ data: gainedCore } as MessageEvent);
    const gainedMsg = posted.at(-1) as { changedFactionIds?: number[]; coreQuotaFactionIds?: number[] };
    expect(gainedMsg.changedFactionIds).toContain(3);
    expect(gainedMsg.coreQuotaFactionIds).toContain(3);

    // 同値再送時は不要な再パック・通知を行わない
    posted.length = 0;
    mockSelf.onmessage!({
      data: {
        type: 'setAssimilationReq',
        assimilationRequiredTicks: 10,
        maxLayers: 30,
      },
    } as MessageEvent);
    expect(posted).toHaveLength(0);
  });

  it('OP_SERVER_CELL_DIFF は 64タイル超でも疎な差分を維持する', async () => {
    const size = 1024;
    const snapshotBytes = new Uint8Array(size * size * CELL_BYTES);
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      headers: new Headers({
        'x-snapshot-version': '1',
        'x-board-width': String(size),
        'x-board-height': String(size),
      }),
      arrayBuffer: async () => snapshotBytes.buffer.slice(0),
    })) as unknown as ReturnType<typeof vi.fn>;

    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: size, boardHeight: size,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    await vi.waitFor(() => {
      expect(posted.some((m) => (m as { type?: string }).type === 'snapshotReady')).toBe(true);
    });

    // 1) 離れた2タイル (5,5) と (900,900) -> dirtyRects が2件送信される
    posted.length = 0;
    const frameSplit = buildCellDiffFrame(2n, [
      { x: 5, y: 5, colorId: 2, factionId: 1 },
      { x: 900, y: 900, colorId: 3, factionId: 1 },
    ]);
    getSocket()!.onmessage!({ data: frameSplit } as MessageEvent);
    const msgSplit = posted.find((m) => (m as { type?: string }).type === 'dirtyRectFallback') as
      | { dirtyRects?: Array<{ minX: number; minY: number; maxX: number; maxY: number }> }
      | undefined;
    expect(msgSplit).toMatchObject({ colorLayersOnly: false });
    expect(msgSplit).not.toHaveProperty('ownerRects');
    expect(msgSplit).not.toHaveProperty('layerRects');
    expect(msgSplit?.dirtyRects).toEqual([
      { minX: 5, minY: 5, maxX: 5, maxY: 5, numeric: 3 },
      { minX: 900, minY: 900, maxX: 900, maxY: 900, numeric: 3 },
    ]);

    // 2) 65個の異なる64x64タイル更新時は dirtyRects を保持する
    posted.length = 0;
    const manyTiles: Array<{ x: number; y: number; colorId: number; factionId: number }> = [];
    for (let i = 0; i < 65; i++) {
      manyTiles.push({
        x: (i % 16) * 64 + 1,
        y: Math.floor(i / 16) * 64 + 1,
        colorId: 4,
        factionId: 1,
      });
    }
    getSocket()!.onmessage!({ data: buildCellDiffFrame(3n, manyTiles) } as MessageEvent);
    const msgOverflow = posted.find(
      (m) => (m as { type?: string }).type === 'dirtyRectFallback'
    ) as { dirtyRects?: unknown; minX: number; minY: number; maxX: number; maxY: number } | undefined;
    expect(msgOverflow?.dirtyRects).toHaveLength(65);
    expect(msgOverflow?.minX).toBe(1);
    expect(msgOverflow?.maxX).toBe(15 * 64 + 1);

    const ttlDiff = (version: bigint, ttl: number, mixed = false) => {
      posted.length = 0;
      const cells = [{ x: 5, y: 5, colorId: 2, factionId: 1, flags: ttl << 4 }];
      if (mixed) cells.push({ x: 7, y: 5, colorId: 4, factionId: 1, flags: 0 });
      getSocket()!.onmessage!({ data: buildCellDiffFrame(version, cells) } as MessageEvent);
      return posted.find(m => (m as { type: string }).type === 'dirtyRectFallback') as {
        gpuDirtyRects: unknown[]; patchBytes: ArrayBuffer;
      };
    };
    expect(ttlDiff(4n, 10).gpuDirtyRects).toHaveLength(1);
    const nine = ttlDiff(5n, 9);
    expect(nine.gpuDirtyRects).toEqual([]);
    expect(new Uint8Array(nine.patchBytes)[7]).toBe(9 << 4);
    expect(ttlDiff(6n, 1, true).gpuDirtyRects).toEqual([{ minX: 7, minY: 5, maxX: 7, maxY: 5 }]);
    expect(ttlDiff(7n, 0)).toMatchObject({ colorLayersOnly: false, gpuDirtyRects: [expect.anything()] });
    const layersDiff = (v: bigint, layers: number) => {
      getSocket()!.onmessage!({ data: buildCellDiffFrame(v, [{ x: 5, y: 5, colorId: 2, factionId: 1, layers }]) } as MessageEvent);
      return posted.at(-1) as { gpuDirtyRects: unknown[]; patchBytes: ArrayBuffer };
    };
    const setLimit = (maxLayers: number) => mockSelf.onmessage!({
      data: { type: 'setAssimilationReq', assimilationRequiredTicks: 10, maxLayers },
    } as MessageEvent);
    setLimit(15);
    expect(new Uint8Array(layersDiff(8n, 3).patchBytes)[13] & 15).toBe(3);
    setLimit(32);
    const changed = layersDiff(9n, 4);
    expect(changed).toMatchObject({ colorLayersOnly: true, recolorOnly: false });
    expect(changed.gpuDirtyRects).toHaveLength(1);
    expect(new Uint8Array(changed.patchBytes)[13] & 15).toBe(3);
    expect(layersDiff(10n, 5).gpuDirtyRects).toEqual([]);
  });
});

describe('network.worker WebSocket connect timeout & resume recovery', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  function sendInit(mockSelf: { onmessage: ((ev: MessageEvent) => void) | null }) {
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16, boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
  }

  it('操作結果のUTF-8バイト長を検証し、途中で切れたフレームは無視する', async () => {
    vi.useFakeTimers();
    const { mockSelf, sockets, posted } = await setupWorkerEnv(vi.fn());
    sendInit(mockSelf);
    const message = '領土🌱';
    const body = new TextEncoder().encode(message);
    const frame = new Uint8Array([OP_SERVER_ACTION_RESULT, 2, 1, 2, 3, 0, 4, 1, 5, 2, body.length, 0, ...body]);
    const receive = (data: ArrayBuffer) => sockets[0].onmessage!({ data } as MessageEvent);
    posted.length = 0;
    receive(frame.buffer.slice(0, 11));
    receive(frame.buffer.slice(0, -1));
    expect(posted).toEqual([]);
    receive(frame.buffer);
    expect(posted).toEqual([{
      type: 'actionResult', status: 2, ap: 0x030201, targetFaction: 260, costAp: 517, message, wsGen: 1, snapshotGen: 1, wsConnSeq: 1,
    }]);
  });

  it('旧世代・混雑・送信例外では対象の操作だけ失敗させ、バッチ終了は再送しない', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(async () => new Response(
      new Uint8Array(16 * 16 * CELL_BYTES),
      { headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '1' } }
    ));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    sockets[0].onmessage!({
      data: new Uint8Array([
        OP_SERVER_EVENT_JSON,
        ...new TextEncoder().encode(JSON.stringify({
          type: 'ws_session_ready', conn_id: 10, user_id: 1, logout_id: 'sess-1',
        })),
      ]).buffer,
    } as MessageEvent);
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    const socket = Object.assign(sockets[0], { bufferedAmount: 0 });
    const send = (actionId: number, wsGen = 1, type = 'sendAction') =>
      mockSelf.onmessage!({ data: { type, actionId, wsGen, x: 1, y: 2, mode: 1, colorId: 3, batchId: 4 } } as MessageEvent);
    posted.length = 0;
    send(1, 0);
    send(2, 0, 'sendBatchEnd');
    socket.bufferedAmount = 1_048_577;
    send(3);
    expect(socket.send).not.toHaveBeenCalled();
    socket.bufferedAmount = 1_048_576;
    send(4);
    send(5, 1, 'sendBatchEnd');
    expect(socket.send).toHaveBeenCalledTimes(2);
    socket.send.mockImplementation(() => { throw new Error('closed'); });
    send(6);
    send(7, 1, 'sendBatchEnd');
    expect(socket.send).toHaveBeenCalledTimes(4);
    expect(posted).toMatchObject([
      { type: 'actionSendFailed', actionId: 1, wsGen: 0 },
      { type: 'batchEndSendFailed', batchId: 4, wsGen: 0 },
      { type: 'actionSendFailed', actionId: 3, wsGen: 1 },
      { type: 'actionSendFailed', actionId: 6, wsGen: 1 },
      { type: 'batchEndSendFailed', batchId: 4, wsGen: 1 },
    ]);
  });

  it('初回同期・再接続同期の完了前はソケットOPENでも操作送信を拒否し、同期完了後に送信可能になる', async () => {
    vi.useFakeTimers();
    let resolveSnapshot!: (res: Response) => void;
    const fetchMock = vi.fn(() => new Promise<Response>((resolve) => {
      resolveSnapshot = resolve;
    }));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    const sendSessionReady = (
      socket: (typeof sockets)[number],
      connId: number,
      userId: number | null,
      logoutId: string | null
    ) =>
      socket.onmessage!({
        data: new Uint8Array([
          OP_SERVER_EVENT_JSON,
          ...new TextEncoder().encode(JSON.stringify({
            type: 'ws_session_ready', conn_id: connId, user_id: userId, logout_id: logoutId,
          })),
        ]).buffer,
      } as MessageEvent);
    sendSessionReady(sockets[0], 1, 1, 'sess-1');
    const send = (actionId: number, wsGen = 1) =>
      mockSelf.onmessage!({ data: { type: 'sendAction', actionId, wsGen, x: 1, y: 2, mode: 0, colorId: 0 } } as MessageEvent);

    // 1. ソケットは OPEN だが初回 tickSync・スナップショット完了前 → 送信拒否
    send(1, 1);
    expect(sockets[0].send).not.toHaveBeenCalled();
    expect(posted).toContainEqual(expect.objectContaining({
      type: 'actionSendFailed',
      actionId: 1,
      wsGen: 1,
    }));

    // 2. tickSync 受信後、スナップショット取得中も送信拒否
    sendInitialTick(sockets[0]);
    send(2, 1);
    expect(sockets[0].send).not.toHaveBeenCalled();
    expect(posted).toContainEqual(expect.objectContaining({
      type: 'actionSendFailed',
      actionId: 2,
      wsGen: 1,
    }));

    // 3. スナップショット完了後は boardSyncStatus(synced: true) が通知され送信可能になる
    resolveSnapshot(new Response(
      new Uint8Array(16 * 16 * CELL_BYTES),
      { headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '10' } }
    ));
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 });
    send(3, 1);
    expect(sockets[0].send).toHaveBeenCalledTimes(1);

    // 4. 再接続直後はソケットOPENでも再同期完了まで synced: false となり送信拒否
    mockSelf.onmessage!({ data: { type: 'reconnect', wsUrl: 'ws://test/ws', wsGen: 2 } } as MessageEvent);
    expect(sockets).toHaveLength(2);
    expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: false, wsGen: 2, wsConnSeq: 2 });
    send(4, 2);
    expect(sockets[1].send).not.toHaveBeenCalled();
    expect(posted).toContainEqual(expect.objectContaining({
      type: 'actionSendFailed',
      actionId: 4,
      wsGen: 2,
    }));

    // 5. 再接続後のスナップショット同期完了だけでは本人照合前のため送信拒否、ws_session_ready 一致で送信可能になる
    sendInitialTick(sockets[1]);
    resolveSnapshot(new Response(
      new Uint8Array(16 * 16 * CELL_BYTES),
      { headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '11' } }
    ));
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).not.toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 2, wsConnSeq: 2 });
    send(5, 2);
    expect(sockets[1].send).not.toHaveBeenCalled();

    sendSessionReady(sockets[1], 2, 1, 'sess-1');
    expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 2, wsConnSeq: 2 });
    send(6, 2);
    expect(sockets[1].send).toHaveBeenCalledTimes(1);
  });

  it('再接続後に WS 本人・セッションが画面と不一致なら盤面同期後でも単発・一括塗りを拒否し、再同期一致で再開する', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(async () => new Response(
      new Uint8Array(16 * 16 * CELL_BYTES),
      { headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '20' } }
    ));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-a' },
    } as MessageEvent);
    const emitReady = (
      socket: (typeof sockets)[number],
      connId: number,
      userId: number | null,
      logoutId: string | null
    ) =>
      socket.onmessage!({
        data: new Uint8Array([
          OP_SERVER_EVENT_JSON,
          ...new TextEncoder().encode(JSON.stringify({
            type: 'ws_session_ready', conn_id: connId, user_id: userId, logout_id: logoutId,
          })),
        ]).buffer,
      } as MessageEvent);

    // 初回接続は一致して操作可能
    emitReady(sockets[0], 101, 1, 'sess-a');
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 });

    // 同一 wsGen での自動再接続（別アカウントまたは別セッションの Cookie で接続）
    posted.length = 0;
    sockets[0].onclose!();
    vi.advanceTimersByTime(5_000);
    expect(sockets).toHaveLength(2);
    sockets[1].readyState = 1;
    sockets[1].onopen!();
    sendInitialTick(sockets[1]);
    await vi.advanceTimersByTimeAsync(0);
    // 盤面は完了したが、WS 本人がユーザー2（sess-b）なので不一致
    emitReady(sockets[1], 102, 2, 'sess-b');
    expect(posted).not.toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 2 });

    // 単発塗り・一括塗り（同じ勢力指定でも）両方拒否される
    mockSelf.onmessage!({
      data: {
        type: 'sendAction', actionId: 10, wsGen: 1, x: 1, y: 1, mode: 0, colorId: 1,
        expectedFactionId: 5, expectedUserId: 1, expectedLogoutId: 'sess-a',
      },
    } as MessageEvent);
    mockSelf.onmessage!({
      data: {
        type: 'sendAction', actionId: 11, wsGen: 1, x: 2, y: 2, mode: 0, colorId: 1,
        batchId: 1, expectedFactionId: 5, expectedUserId: 1, expectedLogoutId: 'sess-a',
      },
    } as MessageEvent);
    expect(sockets[1].send).not.toHaveBeenCalled();
    expect(posted).toContainEqual(expect.objectContaining({ type: 'actionSendFailed', actionId: 10 }));
    expect(posted).toContainEqual(expect.objectContaining({ type: 'actionSendFailed', actionId: 11 }));

    // 画面側がユーザー2（sess-b）へ再同期されると操作可能に戻る
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 2, logoutId: 'sess-b' },
    } as MessageEvent);
    expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 2 });
    mockSelf.onmessage!({
      data: {
        type: 'sendAction', actionId: 12, wsGen: 1, x: 2, y: 2, mode: 0, colorId: 1,
        expectedFactionId: 5, expectedUserId: 2, expectedLogoutId: 'sess-b',
      },
    } as MessageEvent);
    expect(sockets[1].send).toHaveBeenCalledTimes(1);
  });

  async function setupClamp(width = 16, height = 16) {
    let version = 5;
    const fetchMock = vi.fn(async (url: string, _init: RequestInit) => new Response(
      new Uint8Array(width * height * (url === '/dev' ? 1 : CELL_BYTES)),
      { headers: { 'x-board-width': String(width), 'x-board-height': String(height),
        'x-snapshot-version': url === '/dev' ? String(version) : '5',
        'x-board-generation': '1:0', 'x-board-persistent-generation': '0' } }
    ));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    const send = (data: object) => mockSelf.onmessage!({ data } as MessageEvent);
    const receive = (event: object) => sockets[0].onmessage!({ data: new Uint8Array([
      OP_SERVER_EVENT_JSON, ...new TextEncoder().encode(JSON.stringify(event)),
    ]).buffer } as MessageEvent);
    send({ type: 'init', snapshotUrl: '/board', devSnapshotUrl: '/dev', wsUrl: 'ws://localhost/ws',
      boardWidth: width, boardHeight: height, sabEnabled: false, bufferGen: 1, wsGen: 1 });
    send({ type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 's' });
    receive({ type: 'ws_session_ready', conn_id: 1, user_id: 1, logout_id: 's' });
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    fetchMock.mockClear();
    const snapshot = posted.find(m => (m as { type: string }).type === 'snapshotReady') as { snapshotGen: number };
    posted.length = 0;
    const clamp = { type: 'resync_required', scope: 'development', dev_version: 6,
      board_version: '5', board_generation: '1:0', persistent_generation: '0' };
    return { send, receive, posted, fetchMock, clamp, snapshot, socket: sockets[0],
      setVersion: (v: number) => { version = v; } };
  }

  it('非SABの上限15→32後に同じ色の4層差分を描画転送する', async () => {
    vi.useFakeTimers();
    const { send, socket, posted } = await setupClamp();
    const { makeDeps } = await import('../ui/hooks/gameWorkers/netWorkerHandler.testHelpers');
    const { packAllCellsToRgba8ui } = await import('../shared/protocol');
    const { deps, buffers, uploadDirtyRect } = makeDeps({ wsGenRef: { current: 1 } });
    Object.assign(buffers, { boardWidth: 16, boardHeight: 16, rawCells: new Uint8Array(256 * CELL_BYTES),
      gpuTex: new Uint8Array(256 * 4) });
    const { BoardGLRenderer } = await import('../renderer/glRenderer');
    Object.assign(deps.renderer, { getCssSize: () => ({ width: 240, height: 240 }),
      camera: { cx: 8, cy: 8, zoom: 10 }, acceptGpuBatch: BoardGLRenderer.prototype.acceptGpuBatch });
    const handle = createNetWorkerMessageHandler(deps, vi.fn());
    const cap = (maxLayers: number) => {
      Object.assign(deps.params.stateRef.current.season.game_rules!, { max_layers: maxLayers });
      send({ type: 'setAssimilationReq', assimilationRequiredTicks: 10, maxLayers });
      packAllCellsToRgba8ui(buffers.rawCells, buffers.gpuTex, 16, 10, maxLayers, 16);
    };
    const patch = (v: bigint, layers: number) => {
      posted.length = 0;
      socket.onmessage!({ data: buildCellDiffFrame(v, [{ x: 1, y: 1, colorId: 2, factionId: 1, layers }]) } as MessageEvent);
      for (const data of posted) handle({ data } as MessageEvent);
    };
    cap(15);
    patch(6n, 3);
    expect(buffers.gpuTex[69] & 15).toBe(3);
    cap(32);
    expect(buffers.gpuTex[69] & 15).toBe(2);
    uploadDirtyRect.mockClear();
    patch(7n, 4);
    expect(buffers.gpuTex[69] & 15).toBe(3);
    expect(uploadDirtyRect).toHaveBeenCalledOnce();
    patch(8n, 5);
    expect(uploadDirtyRect).toHaveBeenCalledOnce();
  });

  it('50万マス30接続で開発度の全量失効と通常の全同期を比較する', async () => {
    vi.useFakeTimers();
    const counts = { scoped: [0, 0], full: [0, 0] };
    for (let i = 0; i < 30; i++) {
      const { fetchMock, receive, clamp, setVersion } = await setupClamp(1000, 500);
      setVersion(6);
      for (const kind of ['scoped', 'full'] as const) {
        fetchMock.mockClear();
        receive(kind === 'full' ? { type: 'resync_required' } : clamp);
        await vi.advanceTimersByTimeAsync(0);
        for (const [url] of fetchMock.mock.calls) counts[kind][url === '/board' ? 0 : 1]++;
      }
      vi.clearAllTimers();
    }
    expect(counts).toEqual({ scoped: [0, 30], full: [30, 30] });
  }, 30000);

  it('クランプ後の連続版を開発度GETだけで復元し開発操作を再開する', async () => {
    vi.useFakeTimers();
    const { send, receive, clamp, socket, posted, fetchMock } = await setupClamp();
    fetchMock.mockResolvedValueOnce(new Response(new Uint8Array(256), { headers: {
      'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '6',
      'x-board-generation': '1:0', 'x-board-persistent-generation': '0',
      'x-dev-patches': '[8,[[1,1,2],[1,1,3]]]',
    } }));
    receive(clamp);
    await vi.advanceTimersByTimeAsync(0);
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/dev']);
    expect(posted).toContainEqual(expect.objectContaining({ type: 'devSnapshotReady', snapshotVersion: 8 }));
    send({ type: 'sendAction', actionId: 1, wsGen: 1, x: 1, y: 1, mode: 3, colorId: 1, expectedFactionId: 1 });
    expect(socket.send).toHaveBeenCalledOnce();
  });

  it('開発度10→12でGET待機中のPNG判定と見積もりを失効し正式同期で戻す', async () => {
    vi.useFakeTimers();
    const { receive, clamp, socket, posted, fetchMock, setVersion } = await setupClamp();
    const { makeDeps } = await import('../ui/hooks/gameWorkers/netWorkerHandler.testHelpers');
    const { beginMapDevelopment, mapDevelopmentReady } = await import('../renderer/mapDevelopment');
    const { createNetWorkerMessageHandler } = await import('../ui/hooks/gameWorkers/netWorkerHandler');
    const { deps, buffers, logicPostMessage } = makeDeps({
      wsGenRef: { current: 1 }, requestOverlayRedrawRef: { current: vi.fn() },
      developmentGenRef: { current: 0 },
    });
    Object.assign(buffers, { boardWidth: 16, boardHeight: 16 });
    const cells = new Uint8Array(256);
    buffers.devCells = cells;
    deps.renderer.uploadDevFull = vi.fn();
    const handle = createNetWorkerMessageHandler(deps, vi.fn());
    setVersion(10);
    receive({ ...clamp, dev_version: 10 });
    await vi.advanceTimersByTimeAsync(0);
    const initial = posted.find(m => (m as { type: string }).type === 'devSnapshotReady') as {
      wsGen: number; bufferGen: number; snapshotGen: number; wsConnSeq: number;
    };
    beginMapDevelopment(cells, initial);
    const ready = () => mapDevelopmentReady({ cells, bufferGen: 1, wsGen: 1, conn: initial.wsConnSeq });
    handle({ data: initial } as MessageEvent);
    expect(ready()).toBe(true);
    posted.length = 0;
    let release!: (r: Response) => void;
    fetchMock.mockImplementationOnce(() => new Promise<Response>(resolve => { release = resolve; }));
    const frame = new Uint8Array(DEV_DIFF_HEADER_BYTES + 5);
    const dv = new DataView(frame.buffer);
    frame[0] = OP_SERVER_DEV_DIFF;
    dv.setBigUint64(1, 12n, true);
    dv.setUint32(9, 1, true);
    frame[17] = 44;
    socket.onmessage!({ data: frame.buffer } as MessageEvent);
    for (const data of posted) handle({ data } as MessageEvent);
    expect(ready()).toBe(false);
    expect(logicPostMessage).toHaveBeenLastCalledWith({ type: 'devReady', ready: false, generation: 2 });
    posted.length = 0;
    release(new Response(new Uint8Array(256).fill(44), { headers: {
      'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '12',
      'x-board-generation': '1:0', 'x-board-persistent-generation': '0',
    } }));
    await vi.advanceTimersByTimeAsync(0);
    for (const data of posted) handle({ data } as MessageEvent);
    expect(ready()).toBe(true);
    expect(cells[0]).toBe(44);
    expect(logicPostMessage).toHaveBeenLastCalledWith({ type: 'devReady', ready: true, generation: 4 });
  });

  it('失効版より古い応答では開発だけ拒否し、完全版の再取得後に再開する', async () => {
    vi.useFakeTimers();
    const { send, receive, clamp, socket, posted, snapshot, fetchMock, setVersion } = await setupClamp();
    const action = (mode: number) => send({ type: 'sendAction', actionId: 1, wsGen: 1,
      x: 1, y: 1, mode, colorId: 1, expectedFactionId: 1 });
    receive(clamp);
    expect(posted).toContainEqual(expect.objectContaining({ type: 'devSnapshotUnsynced', snapshotGen: snapshot.snapshotGen }));
    action(3);
    expect(socket.send).not.toHaveBeenCalled();
    action(0);
    expect(socket.send).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(0);
    action(3);
    expect(socket.send).toHaveBeenCalledTimes(1);
    expect(posted).not.toContainEqual(expect.objectContaining({ type: 'devSnapshotReady' }));
    setVersion(6);
    await vi.advanceTimersByTimeAsync(500);
    expect(fetchMock.mock.calls.map(([url, init]) => [url, init.headers])).toEqual([
      ['/dev', { 'x-dev-replay': '1' }], ['/dev', undefined],
    ]);
    expect(posted).toContainEqual(expect.objectContaining({ type: 'devSnapshotReady', snapshotVersion: 6 }));
    action(3);
    expect(socket.send).toHaveBeenCalledTimes(2);
  });

  it.each([{ board_version: '6' }, { board_generation: '1:1' }, { persistent_generation: '1' }])(
    '盤面版・世代の不一致 %j は通常の全同期を維持する', async mismatch => {
      vi.useFakeTimers();
      const { receive, clamp, fetchMock, setVersion } = await setupClamp();
      setVersion(6);
      receive({ ...clamp, ...mismatch });
      await vi.advanceTimersByTimeAsync(0);
      expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/board', '/dev']);
    }
  );

  it('開発度取得中も通常差分は適用し、通常差分が欠落すれば全同期する', async () => {
    vi.useFakeTimers();
    const { receive, clamp, socket, posted, fetchMock, setVersion } = await setupClamp();
    setVersion(6);
    receive(clamp);
    const diff = (v: bigint) => socket.onmessage!({ data: buildCellDiffFrame(v, [
      { x: 1, y: 1, colorId: 1, factionId: 1 },
    ]) } as MessageEvent);
    diff(6n);
    expect(posted).toContainEqual(expect.objectContaining({ type: 'dirtyRectFallback' }));
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/dev']);
    diff(8n);
    await vi.advanceTimersByTimeAsync(0);
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(['/dev', '/board', '/dev']);
  });

  it('取得中の再同期通知を後続1回にまとめ、最新の盤面だけを確定する', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(async (_url: string, _init: RequestInit) => new Response(
      new Uint8Array(16 * 16 * CELL_BYTES),
      { headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '5' } }
    ));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    sockets[0].onmessage!({
      data: new Uint8Array([
        OP_SERVER_EVENT_JSON,
        ...new TextEncoder().encode(JSON.stringify({
          type: 'ws_session_ready', conn_id: 10, user_id: 1, logout_id: 'sess-1',
        })),
      ]).buffer,
    } as MessageEvent);
    sendInitialTick(sockets[0]);
    const frame = new Uint8Array([OP_SERVER_EVENT_JSON, ...new TextEncoder().encode('{"type":"resync_required"}')]);
    for (let i = 0; i < 5; i++) {
      sockets[0].onmessage!({ data: frame.buffer } as MessageEvent);
    }
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][1].signal?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(posted.filter(m => (m as { type?: string }).type === 'snapshotReady')).toHaveLength(1);
  });

  it('不正JSONを無視し、再同期の予約中でもシーズン変更で取得を中断する', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn((_url: string, _init: RequestInit) => new Promise<Response>(() => {}));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    sockets[0].onmessage!({
      data: new Uint8Array([
        OP_SERVER_EVENT_JSON,
        ...new TextEncoder().encode(JSON.stringify({
          type: 'ws_session_ready', conn_id: 10, user_id: 1, logout_id: 'sess-1',
        })),
      ]).buffer,
    } as MessageEvent);
    sendInitialTick(sockets[0]);
    posted.length = 0;
    const receive = (json: string) => sockets[0].onmessage!({
      data: new Uint8Array([OP_SERVER_EVENT_JSON, ...new TextEncoder().encode(json)]).buffer,
    } as MessageEvent);
    receive('{');
    expect(posted).toEqual([]);
    receive('{"type":"resync_required"}');
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls[0][1].signal?.aborted).toBe(false);
    receive('{"type":"season_reset"}');
    expect(fetchMock.mock.calls[0][1].signal?.aborted).toBe(true);
    expect(posted).toEqual(['resync_required', 'season_reset'].map(type => ({
      type: 'serverEvent', event: { type }, wsGen: 1, wsConnSeq: 1,
    })));
  });

  it('スナップショット取得失敗後は再取得し、成功まで差分を反映しない', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn().mockRejectedValueOnce(new Error('offline'))
      .mockImplementation(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    sockets[0].onmessage!({
      data: new Uint8Array([
        OP_SERVER_EVENT_JSON,
        ...new TextEncoder().encode(JSON.stringify({
          type: 'ws_session_ready', conn_id: 10, user_id: 1, logout_id: 'sess-1',
        })),
      ]).buffer,
    } as MessageEvent);
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).toContainEqual(expect.objectContaining({ type: 'error' }));
    sockets[0].onmessage!({ data: buildCellDiffFrame(1n, [{ x: 0, y: 0, colorId: 1, factionId: 1 }]) } as MessageEvent);
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(posted).not.toContainEqual(expect.objectContaining({ type: 'dirtyRectFallback' }));
  });

  it('接続が遅い場合は暫定表示用に取得し、購読開始時に再取得する', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    vi.advanceTimersByTime(3000);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    sendInitialTick(sockets[0]);
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it.each([true, false])('再接続直後の再確保は初回同期かタイムアウトまで待つ (Tick=%s)', async (tick) => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({ data: { type: 'reconnect', wsUrl: 'ws://localhost/ws' } } as MessageEvent);
    mockSelf.onmessage!({ data: {
      type: 'resizeBuffers', snapshotUrl: '/api/board/snapshot',
      boardWidth: 32, boardHeight: 16, sabEnabled: false, bufferGen: 2,
    } } as MessageEvent);
    sockets[1].onopen!();
    expect(fetchMock).not.toHaveBeenCalled();
    if (tick) sendInitialTick(sockets[1]);
    vi.advanceTimersByTime(3000);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it('初回購読前の変更を差分なしで取得し、後続のTickでは再取得しない', async () => {
    const raw = new Uint8Array(16 * 16 * CELL_BYTES);
    const fetchMock = vi.fn(async () => new Response(raw.slice(), {
      headers: { 'x-snapshot-version': '101', 'x-board-width': '16', 'x-board-height': '16' },
    }));
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    sockets[0].onopen!();
    expect(fetchMock).not.toHaveBeenCalled();
    raw[1] = 7;
    sendInitialTick(sockets[0]);
    await vi.waitFor(() => expect(posted).toContainEqual(expect.objectContaining({
      type: 'snapshotReady', rawBytes: raw.buffer,
    })));
    sendInitialTick(sockets[0]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it('CONNECTING のまま 10 秒経過するとタイムアウト破棄され自動再接続する', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    expect(sockets).toHaveLength(1);
    const first = sockets[0];

    // 9.9 秒時点ではまだタイムアウトしない
    vi.advanceTimersByTime(9_999);
    expect(first.close).not.toHaveBeenCalled();
    expect(sockets).toHaveLength(1);

    // 10 秒経過でハングソケットが破棄され、バックオフ後に再接続が開始される
    vi.advanceTimersByTime(1);
    expect(first.close).toHaveBeenCalledTimes(1);
    expect(sockets).toHaveLength(1);

    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(2);
    sockets[1].readyState = 1;
    sockets[1].onopen!();
    expect(posted).toContainEqual(expect.objectContaining({ type: 'wsStatus', connected: true, wsGen: 1 }));
  });

  it('短時間の開通と切断ではバックオフを伸ばし、10 秒間の安定接続でリセットする', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(1);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, { initialReadyState: 0 });
    sendInit(mockSelf);

    for (const [index, delay] of [1_500, 3_000, 6_000, 1_500].entries()) {
      const socket = sockets[index];
      socket.readyState = 1;
      socket.onopen!();
      vi.advanceTimersByTime(index === 3 ? 10_000 : 100);
      socket.onclose!();
      vi.advanceTimersByTime(delay - 1);
      expect(sockets).toHaveLength(index + 1);
      vi.advanceTimersByTime(1);
      expect(sockets).toHaveLength(index + 2);
    }
  });

  it('バックオフ待機中に resume を受けると待機せず即座に再接続しバックオフをリセットする', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(1);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    expect(sockets).toHaveLength(1);
    sockets[0].readyState = 1;
    sockets[0].onopen!();

    // 連続切断でバックオフを伸ばす（1回目 1.5s, 2回目 3s）
    sockets[0].onclose!();
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(2);
    sockets[1].onclose!();

    // バックオフ中（まだ 3s 経過していない）に resume を送ると即座に再接続する
    vi.advanceTimersByTime(100);
    expect(sockets).toHaveLength(2);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sockets).toHaveLength(3);

    // バックオフがリセットされているため、直後に再び閉じても 1.5s 以内に再接続される
    sockets[2].onclose!();
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(4);
  });

  it('CONNECTING 中の resume は 2 秒未満ならソケットを保護し、2 秒以上経過時はハングとみなして即再接続する', async () => {
    vi.useFakeTimers();
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    expect(sockets).toHaveLength(1);

    // 1.5 秒後の resume では進行中のハンドシェイクを壊さない
    vi.advanceTimersByTime(1_500);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sockets).toHaveLength(1);
    expect(sockets[0].close).not.toHaveBeenCalled();

    // 2 秒以上経過後の resume ではハングソケットを破棄して新規接続する
    vi.advanceTimersByTime(600);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sockets[0].close).toHaveBeenCalledTimes(1);
    expect(sockets).toHaveLength(2);
  });

  it('OPEN 状態の resume は直近受信や 2.5 秒以内の PING 重複を避け、無通信時は即時 PING→5 秒無応答で切断・再接続する', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    const sock = sockets[0];
    sock.readyState = 1;
    sock.onopen!();

    // onopen 直後（3 秒未満）の resume は生存確定のため PING を送らない
    vi.advanceTimersByTime(2_000);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).not.toHaveBeenCalled();

    // 3 秒以上無通信後に resume すると即時 PING を送る
    vi.advanceTimersByTime(1_500);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).toHaveBeenCalledTimes(1);
    expect(Array.from(sock.send.mock.calls[0][0] as Uint8Array)).toEqual([OP_CLIENT_PING]);

    // PONG 待機中の resume では二重 PING しない
    vi.advanceTimersByTime(1_000);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).toHaveBeenCalledTimes(1);

    // PONG 受信で pongTimer が解除され、さらに 3 秒以上無通信後の resume で再プローブできる
    sock.onmessage!({ data: new Uint8Array([OP_SERVER_PONG]).buffer } as MessageEvent);
    vi.advanceTimersByTime(3_500);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).toHaveBeenCalledTimes(2);

    // PONG が 5 秒以内に返らなければソケット破棄＆再接続される
    vi.advanceTimersByTime(5_000);
    expect(sock.close).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(2);
  });

  it('pingTimer 発火時に readyState が OPEN でない場合や send 例外時も放置せず再接続へ遷移する', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    const first = sockets[0];
    first.readyState = 1;
    first.onopen!();

    // onclose 未発火のまま CLOSED になった異常ソケットを pingTimer で回収する
    first.readyState = 3;
    vi.advanceTimersByTime(20_000);
    expect(first.close).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(2);

    // 2 本目で send() が例外を投げた場合も即座に切断・再接続へ遷移する
    const second = sockets[1];
    second.readyState = 1;
    second.send.mockImplementationOnce(() => {
      throw new Error('send failed');
    });
    second.onopen!();
    vi.advanceTimersByTime(20_000);
    expect(second.close).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(3);
  });

  it('resume 直後の定期 pingTimer 発火で二重 PING や 5 秒タイムアウト上書きが起きない', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { mockSelf, sockets } = await setupWorkerEnv(fetchMock, {
      initialReadyState: 0,
    });

    sendInit(mockSelf);
    const sock = sockets[0];
    sock.readyState = 1;
    sock.onopen!();

    // t=19s に resume で PING -> 100ms 後に PONG 受信
    vi.advanceTimersByTime(19_000);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(100);
    sock.onmessage!({ data: new Uint8Array([OP_SERVER_PONG]).buffer } as MessageEvent);

    // t=20s に定期 pingTimer が発火しても 2.5 秒未満のためスキップされ、正常接続が誤切断されない
    vi.advanceTimersByTime(900);
    expect(sock.send).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(10_000);
    expect(sock.close).not.toHaveBeenCalled();

    // t=39s に resume で PING 送信（PONG なし）-> t=40s に定期 pingTimer が発火しても上書きされず 5 秒で切断される
    vi.advanceTimersByTime(9_000);
    mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
    expect(sock.send).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(1_000);
    expect(sock.send).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(4_000);
    expect(sock.close).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    expect(sockets).toHaveLength(2);
  });

  it('長方形盤面 (32x16) のスナップショット受信・sizeMismatch再確保・セル差分適用が正しく動作する', async () => {
    const bw = 32;
    const bh = 16;
    const snapshotBytes = new Uint8Array(bw * bh * CELL_BYTES);
    const fetchMock = vi.fn(async () => ({
      ok: true,
      status: 200,
      headers: new Headers({
        'x-snapshot-version': '5',
        'x-board-width': String(bw),
        'x-board-height': String(bh),
      }),
      arrayBuffer: async () => snapshotBytes.buffer.slice(0),
    })) as unknown as ReturnType<typeof vi.fn>;

    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    // 初期バッファサイズ 16x16 で初期化 -> 32x16 スナップショットで sizeMismatch が通知される
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);
    sendInitialTick(getSocket()!);

    await vi.waitFor(() => {
      expect(posted).toContainEqual({
        type: 'sizeMismatch',
        boardWidth: bw,
        boardHeight: bh,
      });
    });

    // resizeBuffers(32x16) で退避済みスナップショットが再利用され snapshotReady が通知される
    posted.length = 0;
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: bw,
        boardHeight: bh,
        sabEnabled: false,
        bufferGen: 2,
      },
    } as MessageEvent);

    const readyMsg = posted.find((m) => (m as { type?: string }).type === 'snapshotReady') as
      | { boardWidth?: number; boardHeight?: number; rawBytes?: ArrayBuffer }
      | undefined;
    expect(readyMsg?.boardWidth).toBe(bw);
    expect(readyMsg?.boardHeight).toBe(bh);
    expect(readyMsg?.rawBytes?.byteLength).toBe(bw * bh * CELL_BYTES);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // 長方形右端 (31, 15) への差分は適用され、高さ範囲外 (5, 16) は無視される
    posted.length = 0;
    const diffFrame = buildCellDiffFrame(6n, [
      { x: 31, y: 15, colorId: 7, factionId: 3 },
      { x: 5, y: 16, colorId: 8, factionId: 4 },
    ]);
    getSocket()!.onmessage!({ data: diffFrame } as MessageEvent);
    const dirtyMsg = posted.find((m) => (m as { type?: string }).type === 'dirtyRectFallback') as
      | { boardWidth?: number; boardHeight?: number; count?: number; minX?: number; maxX?: number; minY?: number; maxY?: number }
      | undefined;
    expect(dirtyMsg?.boardWidth).toBe(bw);
    expect(dirtyMsg?.boardHeight).toBe(bh);
    expect(dirtyMsg?.count).toBe(1);
    expect(dirtyMsg?.minX).toBe(31);
    expect(dirtyMsg?.maxX).toBe(31);
    expect(dirtyMsg?.minY).toBe(15);
    expect(dirtyMsg?.maxY).toBe(15);
  });

  it('sendBatchEnd は接続世代不一致・未接続・送信例外時に batchEndSendFailed を通知する', async () => {
    const fetchMock = vi.fn(() => new Promise<Response>(() => {}));
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        snapshotUrl: '/api/board/snapshot',
        wsUrl: 'ws://localhost/ws',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 5,
      },
    } as MessageEvent);

    const sock = getSocket()!;
    // 1. 接続世代不一致
    posted.length = 0;
    mockSelf.onmessage!({
      data: { type: 'sendBatchEnd', batchId: 21, wsGen: 4 },
    } as MessageEvent);
    expect(posted).toContainEqual({
      type: 'batchEndSendFailed',
      batchId: 21,
      wsGen: 4,
    });

    // 2. ソケット未オープン
    posted.length = 0;
    sock.readyState = 3; // CLOSED
    mockSelf.onmessage!({
      data: { type: 'sendBatchEnd', batchId: 22, wsGen: 5 },
    } as MessageEvent);
    expect(posted).toContainEqual({
      type: 'batchEndSendFailed',
      batchId: 22,
      wsGen: 5,
      wsConnSeq: 1,
    });

    // 3. ws.send 例外
    posted.length = 0;
    sock.readyState = 1; // OPEN
    sock.send.mockImplementation(() => {
      throw new Error('send failed');
    });
    mockSelf.onmessage!({
      data: { type: 'sendBatchEnd', batchId: 23, wsGen: 5 },
    } as MessageEvent);
    expect(posted).toContainEqual({
      type: 'batchEndSendFailed',
      batchId: 23,
      wsGen: 5,
      wsConnSeq: 1,
    });
  });

  it('同じ wsGen での自動再接続時に新しい物理接続の snapshotReady が wsConnSeq を進める', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const raw = new Uint8Array(16 * 16 * CELL_BYTES);
    let snapshotVer = '500';
    const fetchMock = vi.fn(async () =>
      new Response(raw.slice(), {
        headers: {
          'x-snapshot-version': snapshotVer,
          'x-board-width': '16',
          'x-board-height': '16',
        },
      })
    );
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    sockets[0].onopen!();
    sendInitialTick(sockets[0]);
    await vi.waitFor(() =>
      expect(posted).toContainEqual(
        expect.objectContaining({ type: 'snapshotReady', boardVersion: 500 })
      )
    );
    const firstSnap = posted.find(
      (m) => (m as { type?: string } | null)?.type === 'snapshotReady'
    ) as {
      wsConnSeq?: number;
      boardVersion?: number;
    };
    expect(typeof firstSnap.wsConnSeq).toBe('number');

    // 同じ wsGen のまま切断 → 自動再接続（DB 復元で版が 100 に下がる）
    posted.length = 0;
    snapshotVer = '100';
    sockets[0].onclose!();
    await vi.advanceTimersByTimeAsync(2000);
    expect(sockets.length).toBeGreaterThanOrEqual(2);
    sockets[1].onopen!();
    sendInitialTick(sockets[1]);
    await vi.waitFor(() =>
      expect(posted).toContainEqual(
        expect.objectContaining({ type: 'snapshotReady', boardVersion: 100 })
      )
    );
    const secondSnap = posted.find(
      (m) => (m as { type?: string } | null)?.type === 'snapshotReady'
    ) as {
      wsConnSeq?: number;
      boardVersion?: number;
    };
    expect(secondSnap.wsConnSeq).toBe((firstSnap.wsConnSeq ?? 0) + 1);
  });

  for (const sabEnabled of [false, true]) for (const authoritative of [false, true]) {
    it(`同寸法再生成の開発度を旧盤面へ反映せず再照合する SAB=${sabEnabled} 正式=${authoritative}`, async () => {
      vi.useFakeTimers();
      const devCells = new Uint8Array(new SharedArrayBuffer(256));
      let boardReads = 0;
      let devReads = 0;
      const fetchMock = vi.fn(async (url: string) => {
        const dev = url === '/dev';
        if (dev) devReads++;
        else boardReads++;
        // 閲覧時は再起動でプロセス内世代が同じになった場合も再現する。
        const old = !dev && boardReads === 1;
        const generation = old || !authoritative ? '1:7' : '1:8';
        const bytes = dev ? new Uint8Array(256).fill(9) : new Uint8Array(256 * CELL_BYTES);
        return new Response(bytes, { headers: {
          'x-board-width': '16', 'x-board-height': '16',
          'x-board-generation': generation, 'x-snapshot-version': '1',
          'x-board-persistent-generation': old ? '42' : '43',
        } });
      });
      const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
      mockSelf.onmessage!({ data: {
        type: 'init', wsUrl: 'ws://test/ws', snapshotUrl: '/board', devSnapshotUrl: '/dev',
        boardWidth: 16, boardHeight: 16, sabEnabled, bufferGen: 1, wsGen: 1,
        ...(sabEnabled ? {
          rawCellsBuffer: new SharedArrayBuffer(256 * CELL_BYTES),
          gpuTexBuffer: new SharedArrayBuffer(256 * 4),
          devCellsBuffer: devCells.buffer, ctrlBuffer: new SharedArrayBuffer(16),
        } : {}),
      } } as MessageEvent);
      sockets[0].onopen!();
      if (authoritative) sendInitialTick(sockets[0]);
      await vi.advanceTimersByTimeAsync(authoritative ? 0 : 3000);
      expect(devReads).toBe(1);
      const devMessages = () => posted.filter(m => (m as { type: string }).type.startsWith('dev'));
      expect(devMessages()).toEqual([]);
      expect(devCells[0]).toBe(0);
      expect(posted).toContainEqual(expect.objectContaining({ type: 'snapshotReady', boardGeneration: '1:7' }));

      // リセット通知が遅れていても通常盤面から再取得し、新世代でのみ開発度を公開する。
      await vi.advanceTimersByTimeAsync(1000);
      expect(boardReads).toBe(2);
      expect(posted).toContainEqual(expect.objectContaining({ type: 'snapshotReady', boardGeneration: authoritative ? '1:8' : '1:7' }));
      expect(devMessages()).toMatchObject([{ type: 'devSnapshotReady', authoritative }]);
      if (sabEnabled) expect(devCells[0]).toBe(9);
      else expect(new Uint8Array((devMessages()[0] as { devBytes: ArrayBuffer }).devBytes)[0]).toBe(9);

      const event = new TextEncoder().encode(JSON.stringify({ type: 'map_regenerated' }));
      const frame = new Uint8Array(1 + event.length);
      frame[0] = OP_SERVER_EVENT_JSON;
      frame.set(event, 1);
      sockets[0].onmessage!({ data: frame.buffer } as MessageEvent);
      mockSelf.onmessage!({ data: { type: 'retryDevSnapshot' } } as MessageEvent);
      await vi.advanceTimersByTimeAsync(0);
      expect(devReads).toBe(2);
      expect(devMessages()).toHaveLength(1);
    });
  }

  for (const sabEnabled of [false, true]) for (const dev of [false, true]) {
    it(`切断後の旧bodyは正式同期せず再接続後のみ確定 SAB=${sabEnabled} 開発度=${dev}`, async () => {
      vi.useFakeTimers();
      let release!: () => void;
      let gated = true;
      const fetchMock = vi.fn(async (url: string) => {
        const isDev = url === '/dev';
        const bytes = new Uint8Array(256 * (isDev ? 1 : CELL_BYTES));
        const res = new Response(bytes, { headers: {
          'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '1',
        } });
        if (gated && isDev === dev) {
          res.arrayBuffer = () => new Promise((resolve) => {
            release = () => resolve(bytes.buffer);
          });
        }
        return res;
      });
      const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
      mockSelf.onmessage!({ data: {
        type: 'init', wsUrl: 'ws://test/ws', snapshotUrl: '/board', devSnapshotUrl: '/dev',
        boardWidth: 16, boardHeight: 16, sabEnabled, bufferGen: 1, wsGen: 1,
        ...(sabEnabled ? {
          rawCellsBuffer: new SharedArrayBuffer(256 * CELL_BYTES),
          gpuTexBuffer: new SharedArrayBuffer(256 * 4),
          devCellsBuffer: new SharedArrayBuffer(256), ctrlBuffer: new SharedArrayBuffer(16),
        } : {}),
      } } as MessageEvent);
      sockets[0].onopen!();
      sendInitialTick(sockets[0]);
      await vi.advanceTimersByTimeAsync(0);
      sockets[0].onclose!();
      gated = false;
      release();
      await vi.advanceTimersByTimeAsync(0);
      const ready = () => posted.filter((m) =>
        (m as { type: string }).type === (dev ? 'devSnapshotReady' : 'snapshotReady'));
      expect(ready()).toHaveLength(0);
      mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
      sockets[1].onopen!();
      sendInitialTick(sockets[1]);
      await vi.advanceTimersByTimeAsync(0);
      expect(ready()).toMatchObject([{ authoritative: true, wsConnSeq: 2 }]);
    });
  }

  it('旧接続の進行中スナップショットや退避データは接続切り替えで失効し、新接続の初回盤面にならない', async () => {
    vi.useFakeTimers();
    let resolveOldFetch!: (res: Response) => void;
    let callCount = 0;
    const fetchMock = vi.fn(() => {
      callCount += 1;
      if (callCount === 1) {
        return new Promise<Response>((resolve) => {
          resolveOldFetch = resolve;
        });
      }
      return Promise.resolve(
        new Response(new Uint8Array(16 * 16 * CELL_BYTES), {
          headers: { 'x-snapshot-version': '200', 'x-board-width': '16', 'x-board-height': '16' },
        })
      );
    });
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    sockets[0].onopen!();
    sendInitialTick(sockets[0]);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // 旧接続の応答が返る前に再接続（物理接続が切り替わる）
    posted.length = 0;
    mockSelf.onmessage!({ data: { type: 'reconnect', wsUrl: 'ws://test/ws', wsGen: 2 } } as MessageEvent);
    expect(sockets).toHaveLength(2);
    // 旧接続の fetch が後から解決しても snapshotReady を出さない
    resolveOldFetch(
      new Response(new Uint8Array(16 * 16 * CELL_BYTES), {
        headers: { 'x-snapshot-version': '999', 'x-board-width': '16', 'x-board-height': '16' },
      })
    );
    await vi.advanceTimersByTimeAsync(0);
    expect(posted.filter((m) => (m as { type?: string } | null)?.type === 'snapshotReady')).toHaveLength(0);

    // 新接続の初回 Tick 後に取得した正規スナップショットだけが新接続の初回盤面になる
    sockets[1].onopen!();
    sendInitialTick(sockets[1]);
    await vi.advanceTimersByTimeAsync(0);
    const snaps = posted.filter((m) => (m as { type?: string } | null)?.type === 'snapshotReady') as Array<{
      boardVersion?: number;
      wsConnSeq?: number;
      authoritative?: boolean;
    }>;
    expect(snaps).toHaveLength(1);
    expect(snaps[0].boardVersion).toBe(200);
    expect(snaps[0].wsConnSeq).toBe(2);
    expect(snaps[0].authoritative).toBe(true);
  });

  it('sizeMismatch 退避後に接続が切り替わった場合は resizeBuffers で旧退避を再利用せず、初回Tick待ちにする', async () => {
    vi.useFakeTimers();
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(new Uint8Array(32 * 16 * CELL_BYTES), {
          headers: { 'x-snapshot-version': '300', 'x-board-width': '32', 'x-board-height': '16' },
        })
      )
      .mockResolvedValueOnce(
        new Response(new Uint8Array(32 * 16 * CELL_BYTES), {
          headers: { 'x-snapshot-version': '150', 'x-board-width': '32', 'x-board-height': '16' },
        })
      );
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    sockets[0].onopen!();
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).toContainEqual({ type: 'sizeMismatch', boardWidth: 32, boardHeight: 16 });

    // resizeBuffers 前に接続が切り替わる
    posted.length = 0;
    mockSelf.onmessage!({ data: { type: 'reconnect', wsUrl: 'ws://test/ws', wsGen: 2 } } as MessageEvent);
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: 32,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 2,
      },
    } as MessageEvent);
    await vi.advanceTimersByTimeAsync(0);
    // 旧接続の退避データは使われず、新接続の初回Tick前は snapshotReady を出さない
    expect(posted.filter((m) => (m as { type?: string } | null)?.type === 'snapshotReady')).toHaveLength(0);

    sockets[1].onopen!();
    sendInitialTick(sockets[1]);
    await vi.advanceTimersByTimeAsync(0);
    const snaps = posted.filter((m) => (m as { type?: string } | null)?.type === 'snapshotReady') as Array<{
      boardVersion?: number;
      wsConnSeq?: number;
      authoritative?: boolean;
    }>;
    expect(snaps).toHaveLength(1);
    expect(snaps[0].boardVersion).toBe(150);
    expect(snaps[0].wsConnSeq).toBe(2);
    expect(snaps[0].authoritative).toBe(true);
  });

  it('初回Tick前の暫定スナップショットは authoritative: false で通知され、初回Tick後の正規盤面で authoritative: true になる', async () => {
    vi.useFakeTimers();
    let ver = '400';
    const fetchMock = vi.fn(async () =>
      new Response(new Uint8Array(16 * 16 * CELL_BYTES), {
        headers: { 'x-snapshot-version': ver, 'x-board-width': '16', 'x-board-height': '16' },
      })
    );
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    await vi.advanceTimersByTimeAsync(3_000);
    const provisional = posted.find((m) => (m as { type?: string } | null)?.type === 'snapshotReady') as {
      authoritative?: boolean;
      boardVersion?: number;
    };
    expect(provisional).toBeDefined();
    expect(provisional.authoritative).toBe(false);
    expect(provisional.boardVersion).toBe(400);

    posted.length = 0;
    ver = '401';
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    const authoritative = posted.find((m) => (m as { type?: string } | null)?.type === 'snapshotReady') as {
      authoritative?: boolean;
      boardVersion?: number;
    };
    expect(authoritative).toBeDefined();
    expect(authoritative.authoritative).toBe(true);
    expect(authoritative.boardVersion).toBe(401);
  });

  it('同一 wsGen の自動再接続で再同期完了後、旧物理接続番号の操作・一括終了は送出せず失敗通知し、新物理接続番号の操作と応答だけ通す', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const raw = new Uint8Array(16 * 16 * CELL_BYTES);
    const fetchMock = vi.fn(async () =>
      new Response(raw.slice(), {
        headers: {
          'x-snapshot-version': '20',
          'x-board-width': '16',
          'x-board-height': '16',
        },
      })
    );
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);
    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);
    const emitReady = (socket: (typeof sockets)[number], connId: number) =>
      socket.onmessage!({
        data: new Uint8Array([
          OP_SERVER_EVENT_JSON,
          ...new TextEncoder().encode(JSON.stringify({
            type: 'ws_session_ready', conn_id: connId, user_id: 1, logout_id: 'sess-1',
          })),
        ]).buffer,
      } as MessageEvent);
    sockets[0].onopen!();
    emitReady(sockets[0], 1);
    sendInitialTick(sockets[0]);
    await vi.waitFor(() =>
      expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 })
    );

    // 同一 wsGen=1 のまま自動再接続し、再同期まで完了する（メインが切断通知を処理する前に再同期が終わる状況）
    posted.length = 0;
    sockets[0].onclose!();
    await vi.advanceTimersByTimeAsync(2000);
    expect(sockets).toHaveLength(2);
    sockets[1].onopen!();
    emitReady(sockets[1], 2);
    sendInitialTick(sockets[1]);
    await vi.waitFor(() =>
      expect(posted).toContainEqual({ type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 2 })
    );
    posted.length = 0;

    // 1. 旧物理接続番号 (wsConnSeq=1) の sendAction と sendBatchEnd は新ソケットへ送出されない
    mockSelf.onmessage!({
      data: { type: 'sendAction', actionId: 101, wsGen: 1, wsConnSeq: 1, x: 1, y: 1, mode: 0, colorId: 1, confirmWar: false },
    } as MessageEvent);
    mockSelf.onmessage!({
      data: { type: 'sendBatchEnd', batchId: 55, wsGen: 1, wsConnSeq: 1 },
    } as MessageEvent);
    expect(sockets[1].send).not.toHaveBeenCalled();
    expect(posted).toContainEqual(expect.objectContaining({
      type: 'actionSendFailed',
      actionId: 101,
      wsGen: 1,
      wsConnSeq: 1,
    }));
    expect(posted).toContainEqual({
      type: 'batchEndSendFailed',
      batchId: 55,
      wsGen: 1,
      wsConnSeq: 1,
    });

    // 2. 新物理接続番号 (wsConnSeq=2) の sendAction / sendBatchEnd は正常送出され、応答にも wsConnSeq=2 が付く
    posted.length = 0;
    mockSelf.onmessage!({
      data: { type: 'sendAction', actionId: 102, wsGen: 1, wsConnSeq: 2, x: 2, y: 2, mode: 0, colorId: 1, confirmWar: false },
    } as MessageEvent);
    mockSelf.onmessage!({
      data: { type: 'sendBatchEnd', batchId: 56, wsGen: 1, wsConnSeq: 2 },
    } as MessageEvent);
    expect(sockets[1].send).toHaveBeenCalledTimes(2);

    const resBuf = new ArrayBuffer(12);
    const resView = new DataView(resBuf);
    resView.setUint8(0, OP_SERVER_ACTION_RESULT);
    resView.setUint8(1, 0);
    resView.setUint32(2, 42, true);
    resView.setUint16(6, 0, true);
    resView.setUint16(8, 1, true);
    resView.setUint16(10, 0, true);
    sockets[1].onmessage!({ data: resBuf } as MessageEvent);
    expect(posted).toContainEqual(expect.objectContaining({
      type: 'actionResult',
      wsGen: 1,
      wsConnSeq: 2,
      ap: 42,
      costAp: 1,
    }));
  });

  it('盤面先着・本人確認先着の両順で同一セッションなら画面側まで操作再開し、不一致や旧接続では再開しない', async () => {
    vi.useFakeTimers();
    vi.stubGlobal('window', globalThis);
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const raw = new Uint8Array(16 * 16 * CELL_BYTES);
    const fetchMock = vi.fn(async () =>
      new Response(raw.slice(), {
        headers: { 'x-snapshot-version': '10', 'x-board-width': '16', 'x-board-height': '16' },
      })
    );
    const { posted, mockSelf, sockets } = await setupWorkerEnv(fetchMock);

    const boardSyncedRef = { current: false };
    const boardSyncConnSeqRef = { current: null as number | null };
    const wsSessionIdentityRef = { current: null as WsSessionIdentityState | null };
    const wsGenRef = { current: 1 };
    const scheduleMultiSelectPlan = vi.fn();
    const deps = {
      params: {
        wsGenRef,
        wsConnIdRef: { current: null },
        wsSessionIdentityRef,
        wsSubscribedKeyRef: { current: null },
        receivedInitialTickSyncWsGenRef: { current: -1 },
        seasonStatusGenRef: { current: 0 },
        updateSeasonState: vi.fn(),
        knownSeasonIdRef: { current: 1 },
        apVersionRef: { current: 0 },
        syncPhaseAndNotify: vi.fn(),
        syncUserAp: vi.fn(),
        hydrateNotificationsIfReady: vi.fn(),
        clearSeasonNotificationsState: vi.fn(),
        boardSyncedRef,
        boardSyncConnSeqRef,
        bufferGenRef: { current: 1 },
        buffersRef: { current: null },
        timelapseModeRef: { current: false },
        userInitializedRef: { current: true },
        seasonInitializedRef: { current: true },
        hasWsConnectedOnceRef: { current: false },
        onlineCountFromWsRef: { current: false },
        sentActionQueueRef: { current: [] },
        pendingUserEventsRef: { current: [] },
        encirclementTicksMapRef: { current: new Map() },
        stateRef: {
          current: {
            boardWidth: 16,
            boardHeight: 16,
            user: { id: 1, logout_id: 'sess-1', faction_id: 1 },
            factions: [],
            diplomacy: { wars: [], truces: [], ceasefire_proposals: [], alliances: [], alliance_invites: [] },
            season: { season_id: 1, phase: 'active', tick_number: 1, next_tick_unix: 100 },
          },
        },
        setWsConnected: vi.fn(),
        addToast: vi.fn(),
        rejectAllBatchWaitersRef: { current: vi.fn() },
        scheduleMultiSelectPlanRef: { current: scheduleMultiSelectPlan },
        scheduleUserRefresh: vi.fn(),
        scheduleNotifReconnectFetch: vi.fn(),
        scheduleJitteredMetadataRefresh: vi.fn(),
        setSeason: vi.fn(),
        setUser: vi.fn(),
        setBoardLoaded: vi.fn(),
        setLogsLiveSignal: vi.fn(),
        notifyMinimapListeners: vi.fn(),
        refreshActiveInspectRef: { current: vi.fn() },
        scheduleAutoPaintSummaryRefreshRef: { current: vi.fn() },
        autoPaintEditActiveRef: { current: false },
        modalRef: { current: null },
        inFlightRefreshRef: { current: null },
        lastRefreshAtRef: { current: 0 },
        labelDirtyRef: { current: false },
        labelGenRef: { current: 0 },
      },
      renderer: { requestRender: vi.fn(), uploadFullBoard: vi.fn() },
      logicWorker: { postMessage: vi.fn() },
      netWorker: { postMessage: vi.fn() },
      scheduleJitteredEncirclementTicksRefresh: vi.fn(),
      reallocateForBoardSize: vi.fn(),
    } as unknown as NetWorkerHandlerDeps;

    const handler = createNetWorkerMessageHandler(deps, vi.fn());
    const origPost = mockSelf.postMessage;
    mockSelf.postMessage = ((msg: unknown) => {
      origPost(msg);
      handler({ data: msg } as MessageEvent);
    }) as typeof mockSelf.postMessage;

    const emitReady = (socket: (typeof sockets)[number], connId: number, userId: number | null, logoutId: string | null) =>
      socket.onmessage!({
        data: new Uint8Array([
          OP_SERVER_EVENT_JSON,
          ...new TextEncoder().encode(JSON.stringify({
            type: 'ws_session_ready', conn_id: connId, user_id: userId, logout_id: logoutId,
          })),
        ]).buffer,
      } as MessageEvent);

    sendInit(mockSelf);
    mockSelf.onmessage!({
      data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
    } as MessageEvent);

    // 1. 盤面先着（snapshot完了 → ws_session_ready後着）でも serverEvent が先・boardSyncStatus が後となり操作再開する
    sockets[0].onopen!();
    sendInitialTick(sockets[0]);
    await vi.advanceTimersByTimeAsync(0);
    expect(boardSyncedRef.current).toBe(false);

    posted.length = 0;
    emitReady(sockets[0], 101, 1, 'sess-1');
    const evIdx = posted.findIndex((m) => (m as { type?: string }).type === 'serverEvent');
    const syncIdx = posted.findIndex(
      (m) => (m as { type?: string; synced?: boolean }).type === 'boardSyncStatus' && (m as { synced?: boolean }).synced === true
    );
    expect(evIdx).toBeGreaterThanOrEqual(0);
    expect(syncIdx).toBeGreaterThan(evIdx);
    expect(boardSyncedRef.current).toBe(true);
    expect(boardSyncConnSeqRef.current).toBe(1);

    // 2. 再接続で本人確認先着（ws_session_ready → snapshot完了）でも同一セッションなら再開する
    sockets[0].onclose!();
    expect(boardSyncedRef.current).toBe(false);
    await vi.advanceTimersByTimeAsync(2000);
    expect(sockets).toHaveLength(2);
    sockets[1].onopen!();
    emitReady(sockets[1], 102, 1, 'sess-1');
    expect(boardSyncedRef.current).toBe(false);
    sendInitialTick(sockets[1]);
    await vi.advanceTimersByTimeAsync(0);
    expect(boardSyncedRef.current).toBe(true);
    expect(boardSyncConnSeqRef.current).toBe(2);

    // 3. 不一致セッションでは再開しない
    sockets[1].onclose!();
    await vi.advanceTimersByTimeAsync(5000);
    expect(sockets).toHaveLength(3);
    sockets[2].onopen!();
    sendInitialTick(sockets[2]);
    await vi.advanceTimersByTimeAsync(0);
    emitReady(sockets[2], 103, 2, 'sess-other');
    expect(boardSyncedRef.current).toBe(false);
    expect(boardSyncConnSeqRef.current).toBeNull();

    // 4. 旧接続 (wsConnSeq=1) の遅延通知が届いても再開しない
    handler({ data: { type: 'serverEvent', event: { type: 'ws_session_ready', conn_id: 101, user_id: 1, logout_id: 'sess-1' }, wsGen: 1, wsConnSeq: 1 } } as MessageEvent);
    handler({ data: { type: 'boardSyncStatus', synced: true, wsGen: 1, wsConnSeq: 1 } } as MessageEvent);
    expect(boardSyncedRef.current).toBe(false);
    expect(boardSyncConnSeqRef.current).toBeNull();
  });

  it.each([false, true])('SAB=%s 初回3秒以内の連続切断でも閲覧用HTTP取得の期限を失わず、暫定盤面では操作不可を維持し、その後のWS復旧で操作可能になる', async sabEnabled => {
    vi.useFakeTimers();
    const randomSpy = vi.spyOn(Math, 'random').mockReturnValue(0);
    const pendingFetches: Array<{ resolve: (res: Response) => void; signal?: AbortSignal | null }> = [];
    const fetchMock = vi.fn((_url: string, init?: RequestInit) => {
      return new Promise<Response>((resolve) => {
        pendingFetches.push({ resolve, signal: init?.signal });
      });
    });

    try {
      const { mockSelf, sockets, posted } = await setupWorkerEnv(fetchMock);
      mockSelf.onmessage!({ data: {
        type: 'init', snapshotUrl: '/board', devSnapshotUrl: '/dev', wsUrl: 'ws://localhost/ws',
        boardWidth: 16, boardHeight: 16, sabEnabled, bufferGen: 1, wsGen: 1,
        ...(sabEnabled ? { rawCellsBuffer: new SharedArrayBuffer(256 * CELL_BYTES),
          gpuTexBuffer: new SharedArrayBuffer(1024), ctrlBuffer: new SharedArrayBuffer(16),
          devCellsBuffer: new SharedArrayBuffer(256) } : {}),
      } } as MessageEvent);
      mockSelf.onmessage!({
        data: { type: 'syncScreenIdentity', initialized: true, userId: 1, logoutId: 'sess-1' },
      } as MessageEvent);

      const makeSnapshotResponse = (version: string) =>
        new Response(new Uint8Array(16 * 16 * CELL_BYTES), {
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': version,
          },
        });

      // t=200ms: 1回目の切断 → 750ms後に再接続 (t=950ms, connSeq=2)
      await vi.advanceTimersByTimeAsync(200);
      sockets[0].onclose!();
      await vi.advanceTimersByTimeAsync(750);
      expect(sockets).toHaveLength(2);
      expect(fetchMock).not.toHaveBeenCalled();

      // t=1200ms: 2回目の切断 → 1500ms後に再接続 (t=2700ms, connSeq=3)
      await vi.advanceTimersByTimeAsync(250);
      sockets[1].onclose!();
      await vi.advanceTimersByTimeAsync(1500);
      expect(sockets).toHaveLength(3);
      expect(fetchMock).not.toHaveBeenCalled();

      // t=3000ms: 元の3秒期限に到達し、connSeq=3 で閲覧用 HTTP 取得が開始される
      await vi.advanceTimersByTimeAsync(300);
      expect(fetchMock).toHaveBeenCalledTimes(1);
      const staleFetch = pendingFetches[0];

      // 取得完了前に connSeq=3 が切断 → 3000ms後に再接続 (connSeq=4)
      sockets[2].onclose!();
      await vi.advanceTimersByTimeAsync(3000);
      expect(sockets).toHaveLength(4);
      sockets[3].onclose!();
      expect(staleFetch.signal?.aborted).toBe(false);
      expect(fetchMock).toHaveBeenCalledTimes(1);
      staleFetch.resolve(makeSnapshotResponse('11'));
      await vi.advanceTimersByTimeAsync(0);
      pendingFetches[1].resolve(new Response(new Uint8Array(256), {
        headers: { 'x-board-width': '16', 'x-board-height': '16', 'x-snapshot-version': '11' },
      }));
      await vi.advanceTimersByTimeAsync(0);
      expect(posted).toContainEqual(expect.objectContaining({ type: 'devSnapshotReady', authoritative: false }));
      expect(posted).toContainEqual(
        expect.objectContaining({
          type: 'snapshotReady',
          authoritative: false,
          wsConnSeq: 4,
        })
      );
      expect(
        posted.some(
          (m) =>
            (m as { type?: string; synced?: boolean }).type === 'boardSyncStatus' &&
            (m as { synced?: boolean }).synced === true
        )
      ).toBe(false);

      mockSelf.onmessage!({ data: { type: 'resume' } } as MessageEvent);
      // その後の WS 復旧 (open → ws_session_ready → tickSync → 正規 snapshot 成功) で操作可能になる
      sockets[4].readyState = 1;
      sockets[4].onopen!();
      sockets[4].onmessage!({
        data: new Uint8Array([
          OP_SERVER_EVENT_JSON,
          ...new TextEncoder().encode(
            JSON.stringify({
              type: 'ws_session_ready',
              conn_id: 404,
              user_id: 1,
              logout_id: 'sess-1',
            })
          ),
        ]).buffer,
      } as MessageEvent);
      sendInitialTick(sockets[4]);
      expect(fetchMock).toHaveBeenCalledTimes(3);
      pendingFetches[2].resolve(makeSnapshotResponse('12'));
      await vi.advanceTimersByTimeAsync(0);
      expect(posted).toContainEqual(
        expect.objectContaining({
          type: 'snapshotReady',
          authoritative: true,
          wsConnSeq: 5,
        })
      );
      expect(posted).toContainEqual({
        type: 'boardSyncStatus',
        synced: true,
        wsGen: 1,
        wsConnSeq: 5,
      });
    } finally {
      randomSpy.mockRestore();
    }
  });

  it('同サイズの新規空バッファへ再確保した際、有効な退避盤面がなければ閲覧用HTTP取得を再開し、WS正式同期まで操作禁止を維持する', async () => {
    vi.useFakeTimers();
    const raw = new Uint8Array(16 * 16 * CELL_BYTES);
    const fetchMock = vi.fn(async () =>
      new Response(raw.slice(), {
        headers: {
          'x-snapshot-version': '21',
          'x-board-width': '16',
          'x-board-height': '16',
        },
      })
    );
    const { posted, mockSelf } = await setupWorkerEnv(fetchMock);

    // 1) 初回 init (bufferGen=1) で WS 未確立のまま 3 秒経過 → 閲覧用 HTTP スナップショット取得
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://example/ws',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(posted).toContainEqual(
      expect.objectContaining({
        type: 'snapshotReady',
        bufferGen: 1,
        authoritative: false,
      })
    );
    const isSyncedTrue = (m: unknown): boolean => {
      const rec = m as { type?: string; synced?: boolean };
      return rec.type === 'boardSyncStatus' && rec.synced === true;
    };
    expect(posted.some(isSyncedTrue)).toBe(false);

    // 2) タイムラプス終了時と同様に、同サイズ (16x16) の新規空バッファ (bufferGen=2) へ再確保（退避盤面なし）
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 2,
      },
    } as MessageEvent);

    // 新バッファ世代では未取得のため閲覧用 HTTP 取得が再開される
    await vi.advanceTimersByTimeAsync(3_000);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(posted).toContainEqual(
      expect.objectContaining({
        type: 'snapshotReady',
        bufferGen: 2,
        authoritative: false,
      })
    );
    // WS の正式同期完了までは操作禁止 (synced=false) を維持する
    expect(posted.some(isSyncedTrue)).toBe(false);
  });

  it('OP_SERVER_DEV_DIFF を受信すると非SABモードで patchBytes を含む devDiff を転送する', async () => {
    const fetchMock = vi.fn();
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
    const dv = new DataView(frame);
    const u8 = new Uint8Array(frame);
    u8[0] = OP_SERVER_DEV_DIFF;
    dv.setBigUint64(1, 7n, true);
    dv.setUint32(9, 1, true);
    dv.setUint16(13, 3, true);
    dv.setUint16(15, 4, true);
    u8[17] = 55;
    getSocket()!.onmessage!({ data: frame } as MessageEvent);

    const devDiffMsg = posted.find(
      (m) => (m as { type?: string }).type === 'devDiff'
    ) as { count: number; minX: number; minY: number; maxX: number; maxY: number; patchBytes?: ArrayBuffer } | undefined;
    expect(devDiffMsg).toBeDefined();
    expect(devDiffMsg!.count).toBe(1);
    expect(devDiffMsg!.minX).toBe(3);
    expect(devDiffMsg!.minY).toBe(4);
    const patch = new Uint8Array(devDiffMsg!.patchBytes!);
    expect(patch[4]).toBe(55);
  });

  it('開発度HTTP取得中に届いた新しいWS差分を保留し、古いHTTP適用後に新しい差分だけを再生する（SABなし/503再試行）', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    let resolveDevHttp!: (res: Response) => void;
    const devPromise = new Promise<Response>((resolve) => {
      resolveDevHttp = resolve;
    });
    let devFetchCount = 0;
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        if (devFetchCount === 1) return Promise.resolve(new Response('busy', { status: 503 }));
        return devPromise;
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    expect(devFetchCount).toBe(1);
    // 503 のため再試行タイマーが走り、まだ devSnapshotReady は出ない
    expect(posted.some((m) => (m as { type?: string }).type === 'devSnapshotReady')).toBe(false);
    await vi.advanceTimersByTimeAsync(500);
    expect(devFetchCount).toBe(2);

    // HTTP (ver=10) 応答前に古い差分 (ver=9) と新しい差分 (ver=11) を受信
    const makeDevFrame = (ver: bigint, x: number, y: number, dev: number) => {
      const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
      const dv = new DataView(frame);
      const u8 = new Uint8Array(frame);
      u8[0] = OP_SERVER_DEV_DIFF;
      dv.setBigUint64(1, ver, true);
      dv.setUint32(9, 1, true);
      dv.setUint16(13, x, true);
      dv.setUint16(15, y, true);
      u8[17] = dev;
      return frame;
    };
    getSocket()!.onmessage!({ data: makeDevFrame(9n, 3, 4, 22) } as MessageEvent);
    getSocket()!.onmessage!({ data: makeDevFrame(11n, 3, 4, 77) } as MessageEvent);
    // HTTP 待ち中はまだ適用されない
    expect(posted.some((m) => (m as { type?: string }).type === 'devDiff')).toBe(false);

    // 古い HTTP (ver=10, セル(3,4)=15) が到着
    const devArr = new Uint8Array(16 * 16);
    devArr[4 * 16 + 3] = 15;
    resolveDevHttp(
      new Response(devArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '10',
        },
      })
    );
    await vi.advanceTimersByTimeAsync(0);

    const readyIdx = posted.findIndex((m) => (m as { type?: string }).type === 'devSnapshotReady');
    expect(readyIdx).toBeGreaterThanOrEqual(0);
    const diffMsgs = posted.filter((m) => (m as { type?: string }).type === 'devDiff') as Array<{
      devVersion: number;
      patchBytes?: ArrayBuffer;
    }>;
    // ver=9 は HTTP (ver=10) 以下のため破棄され、ver=11 のみが後続適用される
    expect(diffMsgs).toHaveLength(1);
    expect(diffMsgs[0].devVersion).toBe(11);
    expect(new Uint8Array(diffMsgs[0].patchBytes!)[4]).toBe(77);
  });

  it('同じ WS 版の別差分を破棄せず両方適用する', async () => {
    const fetchMock = vi.fn();
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    const makeDevFrame = (ver: bigint, x: number, y: number, dev: number) => {
      const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
      const dv = new DataView(frame);
      const u8 = new Uint8Array(frame);
      u8[0] = OP_SERVER_DEV_DIFF;
      dv.setBigUint64(1, ver, true);
      dv.setUint32(9, 1, true);
      dv.setUint16(13, x, true);
      dv.setUint16(15, y, true);
      u8[17] = dev;
      return frame;
    };

    getSocket()!.onmessage!({ data: makeDevFrame(12n, 1, 2, 11) } as MessageEvent);
    getSocket()!.onmessage!({ data: makeDevFrame(12n, 3, 4, 22) } as MessageEvent);

    const diffMsgs = posted.filter((m) => (m as { type?: string }).type === 'devDiff') as Array<{
      devVersion: number;
      minX: number;
      minY: number;
      patchBytes?: ArrayBuffer;
    }>;
    expect(diffMsgs).toHaveLength(2);
    expect(diffMsgs.map((m) => [m.devVersion, m.minX, m.minY, new Uint8Array(m.patchBytes!)[4]])).toEqual([
      [12, 1, 2, 11],
      [12, 3, 4, 22],
    ]);
  });

  it('resizeBuffers によるバッファ切替後は旧 HTTP 開発度応答と旧再試行タイマーを無効化する', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    let resolveOldDev!: (res: Response) => void;
    const oldDevPromise = new Promise<Response>((resolve) => {
      resolveOldDev = resolve;
    });
    let devFetchCount = 0;
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        return oldDevPromise;
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    expect(devFetchCount).toBe(1);

    // バッファ切替で旧 devSnapshotGen を無効化
    mockSelf.onmessage!({
      data: {
        type: 'resizeBuffers',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 2,
      },
    } as MessageEvent);

    const oldDevArr = new Uint8Array(16 * 16);
    oldDevArr.fill(99);
    resolveOldDev(
      new Response(oldDevArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '10',
        },
      })
    );
    await vi.advanceTimersByTimeAsync(0);
    expect(posted.some((m) => (m as { type?: string }).type === 'devSnapshotReady')).toBe(false);
  });

  it('SAB 有効時は devCells を直接更新し devSnapshotReady/devDiff に転送バッファを含めない', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    const devArr = new Uint8Array(16 * 16);
    devArr[1 * 16 + 2] = 33;
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        return Promise.resolve(
          new Response(devArr, {
            status: 200,
            headers: {
              'x-board-width': '16',
              'x-board-height': '16',
              'x-snapshot-version': '5',
            },
          })
        );
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const rawCellsBuffer = new SharedArrayBuffer(16 * 16 * CELL_BYTES);
    const gpuTexBuffer = new SharedArrayBuffer(16 * 16 * 4);
    const devCellsBuffer = new SharedArrayBuffer(16 * 16);
    const ctrlBuffer = new SharedArrayBuffer(16);
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: true,
        rawCellsBuffer,
        gpuTexBuffer,
        devCellsBuffer,
        ctrlBuffer,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    const devView = new Uint8Array(devCellsBuffer);
    expect(devView[1 * 16 + 2]).toBe(33);
    const readyMsg = posted.find((m) => (m as { type?: string }).type === 'devSnapshotReady') as
      | Record<string, unknown>
      | undefined;
    expect(readyMsg).toBeDefined();
    expect(readyMsg!.devBytes).toBeUndefined();

    const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
    const dv = new DataView(frame);
    const u8 = new Uint8Array(frame);
    u8[0] = OP_SERVER_DEV_DIFF;
    dv.setBigUint64(1, 6n, true);
    dv.setUint32(9, 1, true);
    dv.setUint16(13, 3, true);
    dv.setUint16(15, 4, true);
    u8[17] = 44;
    getSocket()!.onmessage!({ data: frame } as MessageEvent);

    expect(devView[4 * 16 + 3]).toBe(44);
    const diffMsg = posted.find((m) => (m as { type?: string }).type === 'devDiff') as
      | Record<string, unknown>
      | undefined;
    expect(diffMsg).toBeDefined();
    expect(diffMsg!.patchBytes).toBeUndefined();
  });

  it('再接続（サーバー再起動）で旧開発度版40・遅延HTTP・旧差分を失効させ新全量0→差分1を適用する', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    const makeDevFrame = (ver: bigint, x: number, y: number, dev: number) => {
      const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
      const dv = new DataView(frame);
      const u8 = new Uint8Array(frame);
      u8[0] = OP_SERVER_DEV_DIFF;
      dv.setBigUint64(1, ver, true);
      dv.setUint32(9, 1, true);
      dv.setUint16(13, x, true);
      dv.setUint16(15, y, true);
      u8[17] = dev;
      return frame;
    };
    let devFetchCount = 0;
    let resolveStaleDev!: (res: Response) => void;
    const staleDevPromise = new Promise<Response>((resolve) => {
      resolveStaleDev = resolve;
    });
    let resolveNewDev!: (res: Response) => void;
    const newDevPromise = new Promise<Response>((resolve) => {
      resolveNewDev = resolve;
    });
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        if (devFetchCount === 1) {
          const arr = new Uint8Array(16 * 16);
          arr[0] = 4;
          return Promise.resolve(
            new Response(arr, {
              status: 200,
              headers: {
                'x-board-width': '16',
                'x-board-height': '16',
                'x-snapshot-version': '40',
              },
            })
          );
        }
        if (devFetchCount === 2) return staleDevPromise;
        return newDevPromise;
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    expect(devFetchCount).toBe(1);
    const oldSocket = getSocket()!;
    oldSocket.onopen?.();
    const oldOnMessage = oldSocket.onmessage!;

    // 旧接続上で2回目の開発度HTTPを開始させて待機状態にする（未完了のまま再接続）
    const tickFrame = new ArrayBuffer(26);
    new Uint8Array(tickFrame)[0] = OP_SERVER_TICK_SYNC;
    oldOnMessage({ data: tickFrame } as MessageEvent);
    await vi.advanceTimersByTimeAsync(0);
    expect(devFetchCount).toBe(2);

    // 2回目の旧接続HTTPを待機状態のまま再接続（同寸・同バッファ世代）
    mockSelf.onmessage!({
      data: {
        type: 'reconnect',
        wsUrl: 'ws://localhost/ws',
        wsGen: 2,
      },
    } as MessageEvent);
    const newSocket = getSocket()!;
    expect(newSocket).not.toBe(oldSocket);

    // 旧接続の遅延HTTP(ver=41)と旧差分(ver=42)は無視される
    const staleArr = new Uint8Array(16 * 16);
    staleArr[5] = 99;
    resolveStaleDev(
      new Response(staleArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '41',
        },
      })
    );
    oldOnMessage({ data: makeDevFrame(42n, 5, 0, 88) } as MessageEvent);

    // 新接続を開通させて初回Tickを受信すると新全量HTTP(ver=0)→差分(ver=1)を取得
    posted.length = 0;
    newSocket.onopen?.();
    newSocket.onmessage!({ data: tickFrame } as MessageEvent);
    await vi.advanceTimersByTimeAsync(0);

    // 再接続後の新接続で全量 ver=0、続けて差分 ver=1 を適用
    expect(devFetchCount).toBe(3);
    const newArr = new Uint8Array(16 * 16);
    newArr[2] = 3;
    resolveNewDev(
      new Response(newArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '0',
        },
      })
    );
    await vi.advanceTimersByTimeAsync(0);
    newSocket.onmessage!({ data: makeDevFrame(1n, 2, 0, 7) } as MessageEvent);
    await vi.advanceTimersByTimeAsync(0);

    const readyMsgs = posted.filter((m) => (m as { type?: string }).type === 'devSnapshotReady') as Array<{
      snapshotVersion: number | null;
      devBytes?: ArrayBuffer;
    }>;
    // 旧接続の ver=41 は反映されない
    expect(readyMsgs.every((m) => m.snapshotVersion !== 41)).toBe(true);
    const diffMsgs = posted.filter((m) => (m as { type?: string }).type === 'devDiff') as Array<{
      devVersion: number;
      minX: number;
      patchBytes?: ArrayBuffer;
    }>;
    expect(diffMsgs.some((m) => m.devVersion === 42)).toBe(false);
    expect(diffMsgs.some((m) => m.devVersion === 1 && m.minX === 2 && new Uint8Array(m.patchBytes!)[4] === 7)).toBe(
      true
    );
  });

  it('開発度HTTP中に保留差分が512件を超えた場合はオーバーフローを明示し全量再取得で復旧する', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    const makeDevFrame = (ver: bigint, x: number, y: number, dev: number) => {
      const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
      const dv = new DataView(frame);
      const u8 = new Uint8Array(frame);
      u8[0] = OP_SERVER_DEV_DIFF;
      dv.setBigUint64(1, ver, true);
      dv.setUint32(9, 1, true);
      dv.setUint16(13, x, true);
      dv.setUint16(15, y, true);
      u8[17] = dev;
      return frame;
    };
    let devFetchCount = 0;
    let resolveFirst!: (res: Response) => void;
    const firstPromise = new Promise<Response>((resolve) => {
      resolveFirst = resolve;
    });
    let resolveSecond!: (res: Response) => void;
    const secondPromise = new Promise<Response>((resolve) => {
      resolveSecond = resolve;
    });
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        return devFetchCount === 1 ? firstPromise : secondPromise;
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    await vi.advanceTimersByTimeAsync(3_000);
    expect(devFetchCount).toBe(1);

    const sock = getSocket()!;
    // HTTP 中に 513 件の差分を送信（最後だけ別セル (10,10) 値 55）
    for (let i = 1; i <= 512; i++) {
      sock.onmessage!({ data: makeDevFrame(BigInt(10 + i), i % 16, 0, 1) } as MessageEvent);
    }
    sock.onmessage!({ data: makeDevFrame(600n, 10, 10, 55) } as MessageEvent);

    // 1回目 HTTP (ver=10) が成功 → オーバーフロー通知 + まとめて1回の全量再取得
    const firstArr = new Uint8Array(16 * 16);
    resolveFirst(
      new Response(firstArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '10',
        },
      })
    );
    await vi.advanceTimersByTimeAsync(0);

    expect(posted.some((m) => (m as { type?: string }).type === 'devSnapshotOverflow')).toBe(true);
    expect(devFetchCount).toBe(2);

    // 2回目 HTTP (ver=600) がセル (10,10)=55 を含んで復旧
    const secondArr = new Uint8Array(16 * 16);
    secondArr[10 * 16 + 10] = 55;
    resolveSecond(
      new Response(secondArr, {
        status: 200,
        headers: {
          'x-board-width': '16',
          'x-board-height': '16',
          'x-snapshot-version': '600',
        },
      })
    );
    await vi.advanceTimersByTimeAsync(0);

    const readyMsgs = posted.filter((m) => (m as { type?: string }).type === 'devSnapshotReady') as Array<{
      snapshotVersion: number | null;
      devBytes?: ArrayBuffer;
    }>;
    const latest = readyMsgs[readyMsgs.length - 1];
    expect(latest.snapshotVersion).toBe(600);
    expect(new Uint8Array(latest.devBytes!)[10 * 16 + 10]).toBe(55);
  });

  it('開発度HTTP本文が停止してもタイムアウト中断・再試行で復旧し保留差分も反映する', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    const makeDevFrame = (ver: bigint, x: number, y: number, dev: number) => {
      const frame = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + 5);
      const dv = new DataView(frame);
      const u8 = new Uint8Array(frame);
      u8[0] = OP_SERVER_DEV_DIFF;
      dv.setBigUint64(1, ver, true);
      dv.setUint32(9, 1, true);
      dv.setUint16(13, x, true);
      dv.setUint16(15, y, true);
      u8[17] = dev;
      return frame;
    };
    let devFetchCount = 0;
    let firstAborted = false;
    const fetchMock = vi.fn((url: string, init?: RequestInit) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        if (devFetchCount === 1) {
          const fakeRes = {
            ok: true,
            status: 200,
            headers: new Headers({
              'x-board-width': '16',
              'x-board-height': '16',
              'x-snapshot-version': '5',
            }),
            arrayBuffer: () =>
              new Promise<ArrayBuffer>((_resolve, reject) => {
                init?.signal?.addEventListener('abort', () => {
                  firstAborted = true;
                  reject(new DOMException('aborted', 'AbortError'));
                });
              }),
          } as unknown as Response;
          return Promise.resolve(fakeRes);
        }
        const arr = new Uint8Array(16 * 16);
        arr[1 * 16 + 1] = 25;
        return Promise.resolve(
          new Response(arr, {
            status: 200,
            headers: {
              'x-board-width': '16',
              'x-board-height': '16',
              'x-snapshot-version': '10',
            },
          })
        );
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    // 正常WSを開通状態に保ったまま開発度HTTP本文だけを停止させる
    const ws = getSocket()!;
    ws.readyState = 1;
    ws.onopen?.();
    await vi.advanceTimersByTimeAsync(3_000);
    expect(devFetchCount).toBe(1);
    ws.onmessage!({ data: makeDevFrame(11n, 4, 4, 66) } as MessageEvent);

    // 15秒タイムアウトで本文停止中の HTTP を中断し、500ms 後の再試行で復旧
    await vi.advanceTimersByTimeAsync(15_000);
    expect(firstAborted).toBe(true);
    await vi.advanceTimersByTimeAsync(500);
    expect(devFetchCount).toBe(2);

    const readyMsgs = posted.filter((m) => (m as { type?: string }).type === 'devSnapshotReady') as Array<{
      snapshotVersion: number | null;
      devBytes?: ArrayBuffer;
    }>;
    expect(readyMsgs).toHaveLength(1);
    expect(readyMsgs[0].snapshotVersion).toBe(10);
    expect(new Uint8Array(readyMsgs[0].devBytes!)[1 * 16 + 1]).toBe(25);
    const diffMsgs = posted.filter((m) => (m as { type?: string }).type === 'devDiff') as Array<{
      devVersion: number;
      minX: number;
    }>;
    expect(diffMsgs).toHaveLength(1);
    expect(diffMsgs[0].devVersion).toBe(11);
    expect(diffMsgs[0].minX).toBe(4);
  });

  it('初回＋4回の503連続失敗で未同期状態とし、API回復後の再照合で既開発セルを復旧する', async ({ onTestFinished }) => {
    vi.useFakeTimers();
    onTestFinished(() => {
      vi.useRealTimers();
    });
    let devFetchCount = 0;
    const fetchMock = vi.fn((url: string) => {
      if (url === '/api/board/development') {
        devFetchCount += 1;
        if (devFetchCount <= 5) {
          return Promise.resolve(new Response(null, { status: 503 }));
        }
        const arr = new Uint8Array(16 * 16);
        arr[2 * 16 + 3] = 42;
        return Promise.resolve(
          new Response(arr, {
            status: 200,
            headers: {
              'x-board-width': '16',
              'x-board-height': '16',
              'x-snapshot-version': '9',
            },
          })
        );
      }
      const boardBytes = new Uint8Array(16 * 16 * CELL_BYTES);
      return Promise.resolve(
        new Response(boardBytes, {
          status: 200,
          headers: {
            'x-board-width': '16',
            'x-board-height': '16',
            'x-snapshot-version': '1',
          },
        })
      );
    });
    const { posted, mockSelf, getSocket } = await setupWorkerEnv(fetchMock);
    mockSelf.onmessage!({
      data: {
        type: 'init',
        wsUrl: 'ws://localhost/ws',
        snapshotUrl: '/api/board/snapshot',
        devSnapshotUrl: '/api/board/development',
        boardWidth: 16,
        boardHeight: 16,
        sabEnabled: false,
        bufferGen: 1,
        wsGen: 1,
      },
    } as MessageEvent);

    const ws = getSocket()!;
    ws.readyState = 1;
    ws.onopen?.();
    await vi.advanceTimersByTimeAsync(3_000);
    // 500 + 1000 + 2000 + 4000 = 7500ms で初回＋4回の計5回すべて失敗
    await vi.advanceTimersByTimeAsync(7_500);
    expect(devFetchCount).toBe(5);
    expect(posted.some((m) => (m as { type?: string }).type === 'devSnapshotUnsynced')).toBe(true);
    expect(posted.some((m) => (m as { type?: string }).type === 'devSnapshotReady')).toBe(false);

    // 正常WSのハートビート応答を維持したまま 30秒後の低頻度再照合で復旧（以後差分なしでも既開発セル 42 が反映される）
    const pongFrame = new Uint8Array([OP_SERVER_PONG]).buffer;
    for (let i = 0; i < 6; i++) {
      await vi.advanceTimersByTimeAsync(5_000);
      ws.onmessage?.({ data: pongFrame } as MessageEvent);
    }
    expect(devFetchCount).toBe(6);
    const readyMsgs = posted.filter((m) => (m as { type?: string }).type === 'devSnapshotReady') as Array<{
      snapshotVersion: number | null;
      devBytes?: ArrayBuffer;
    }>;
    expect(readyMsgs).toHaveLength(1);
    expect(readyMsgs[0].snapshotVersion).toBe(9);
    expect(new Uint8Array(readyMsgs[0].devBytes!)[2 * 16 + 3]).toBe(42);
  });
});

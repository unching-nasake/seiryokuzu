import { onTestFinished, describe, expect, it, vi } from 'vitest';
import {
  DEV_DIFF_HEADER_BYTES,
  FALLBACK_DEV_PATCH_STRIDE,
  OP_SERVER_DEV_DIFF,
} from '../shared/protocol';
import { createDevelopmentSync } from './developmentSync';

function makeDevDiff(devVersion: bigint, patches: Array<[number, number, number]>): Uint8Array {
  const buf = new ArrayBuffer(DEV_DIFF_HEADER_BYTES + patches.length * FALLBACK_DEV_PATCH_STRIDE);
  const view = new DataView(buf);
  const u8 = new Uint8Array(buf);
  u8[0] = OP_SERVER_DEV_DIFF;
  view.setBigUint64(1, devVersion, true);
  view.setUint32(9, patches.length, true);
  patches.forEach(([x, y, dev], i) => {
    const off = DEV_DIFF_HEADER_BYTES + i * FALLBACK_DEV_PATCH_STRIDE;
    view.setUint16(off, x, true);
    view.setUint16(off + 2, y, true);
    u8[off + 4] = dev;
  });
  return u8;
}

function makeSnapshotResponse(bytes: Uint8Array, version: number, w = 4, h = 4): Response {
  const buf = bytes.slice().buffer;
  return {
    ok: true,
    status: 200,
    headers: new Headers({
      'x-board-width': String(w),
      'x-board-height': String(h),
      'x-snapshot-version': String(version),
    }),
    arrayBuffer: async () => buf,
  } as unknown as Response;
}

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

describe('developmentSync deferred reconciliation', () => {
  it('連続版が欠けた時は完全版を要求し、再接続前の応答は公開しない', async ({ onTestFinished }) => {
    const old = deferred<Response>();
    const fetchMock = vi.fn().mockResolvedValueOnce(makeSnapshotResponse(new Uint8Array(16),10))
      .mockReturnValueOnce(old.promise).mockResolvedValueOnce(makeSnapshotResponse(new Uint8Array(16).fill(4),14));
    vi.stubGlobal('fetch',fetchMock);
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const devCells = new Uint8Array(16);
    let wsConnSeq = 1;
    const postMessage = vi.fn();
    const sync = createDevelopmentSync({
      getContext: () => ({ boardWidth: 4, boardHeight: 4, bufferGen: 1, wsConnSeq, sabEnabled: true, devCells }),
      postMessage,
    });
    sync.fetchSnapshot('/dev',1,1);
    await vi.waitFor(() => expect(postMessage).toHaveBeenCalledTimes(1));
    sync.handleDiff(makeDevDiff(13n, [[2,1,3]]));
    expect(fetchMock.mock.calls[1][1].headers).toBeUndefined();
    wsConnSeq++;
    sync.reset();
    sync.fetchSnapshot('/dev',1,2);
    await vi.waitFor(() => expect(devCells[6]).toBe(4));
    old.resolve(makeSnapshotResponse(new Uint8Array(16),13));
    await Promise.resolve();
    expect([...devCells]).toEqual(Array(16).fill(4));
    sync.reset();
  });

  it.each([9, 10])('クランプ通知版10と撮影版%sを照合して連続差分だけ復元する', async capture => {
    vi.useFakeTimers();
    onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
    const gate = deferred<Response>();
    const get = vi.fn().mockReturnValueOnce(gate.promise).mockReturnValue(new Promise(() => {}));
    vi.stubGlobal('fetch', get);
    const devCells = new Uint8Array(16);
    const sync = createDevelopmentSync({
      getContext: () => ({ boardWidth: 4, boardHeight: 4, bufferGen: 2, wsConnSeq: 5,
        boardGeneration: '1:2', sabEnabled: true, devCells }),
      postMessage: vi.fn(),
    });
    sync.invalidate('/dev', 10);
    expect(get.mock.calls[0][1].headers).toEqual({ 'x-dev-replay': '1' });
    sync.handleDiff(makeDevDiff(13n, [[2,1,4]]));
    const response = makeSnapshotResponse(new Uint8Array(16), capture);
    response.headers.set('x-board-generation', '1:2');
    response.headers.set('x-dev-patches', JSON.stringify([capture + 2, [[1,1,2],[1,1,3]]]));
    gate.resolve(response);
    await vi.advanceTimersByTimeAsync(500);
    expect(sync.isReady()).toBe(capture === 10);
    if (capture === 10) {
      expect([...devCells.slice(5,7)]).toEqual([3,4]);
      expect(get).toHaveBeenCalledTimes(1);
    } else expect(get.mock.calls[1][1].headers).toBeUndefined();
    sync.reset();
  });

  it('撮影後の別マス更新を復元して後着WSと重複しない', async ({ onTestFinished }) => {
    const response = makeSnapshotResponse(new Uint8Array(16), 10);
    response.headers.set('x-dev-patches', '[11,[[1,1,2]]]');
    const fetchMock = vi.fn().mockResolvedValue(response);
    vi.stubGlobal('fetch', fetchMock);
    onTestFinished(() => { vi.unstubAllGlobals(); });
    const devCells = new Uint8Array(16);
    const sync = createDevelopmentSync({
      getContext: () => ({ boardWidth: 4, boardHeight: 4, bufferGen: 2, wsConnSeq: 5, sabEnabled: true, devCells }),
      postMessage: vi.fn(),
    });
    sync.fetchSnapshot('/dev', 2, 5);
    await vi.waitFor(() => expect(devCells[5]).toBe(2));
    sync.handleDiff(makeDevDiff(11n, [[1,1,2]]));
    sync.handleDiff(makeDevDiff(12n, [[2,1,3]]));
    expect([...devCells.slice(5,7)]).toEqual([2,3]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    sync.reset();
  });

  it('全量取得中に保留した開発度差分を再生完了した後に devSnapshotReconcileReady を通知する（SAB/非SAB）', async ({
    onTestFinished,
  }) => {
    for (const sabEnabled of [false, true]) {
      const fetchGate = deferred<Response>();
      const fetchMock = vi.fn().mockImplementationOnce(() => fetchGate.promise);
      vi.stubGlobal('fetch', fetchMock);
      onTestFinished(() => { vi.unstubAllGlobals(); });

      const devCells = new Uint8Array(16);
      const posted: Array<Record<string, unknown>> = [];
      const sync = createDevelopmentSync({
        getContext: () => ({
          boardWidth: 4,
          boardHeight: 4,
          bufferGen: 2,
          wsConnSeq: 5,
          sabEnabled,
          devCells,
        }),
        postMessage: (msg) => {
          posted.push(msg as Record<string, unknown>);
        },
      });

      // 1) +1確定前(ver=10, cell(1,1)=1)の全量取得を開始
      sync.fetchSnapshot('/api/board/dev-snapshot', 2, 5, false, true);
      // 2) 全量取得中に +1 確定の差分(ver=11, cell(1,1)=2)が到着して保留される
      sync.handleDiff(makeDevDiff(11n, [[1, 1, 2]]));

      // 3) 全量応答を解放
      const snap = new Uint8Array(16);
      snap[1 * 4 + 1] = 1;
      fetchGate.resolve(makeSnapshotResponse(snap, 10));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();

      // 順序検証: devSnapshotReady(reconcileDeferred:true) -> devDiff -> devSnapshotReconcileReady
      expect(posted.map((m) => m.type)).toEqual([
        'devSnapshotReady',
        'devDiff',
        'devSnapshotReconcileReady',
      ]);
      expect(posted[0].reconcileDeferred).toBe(true);
      expect(posted[0].authoritative).toBe(true);
      expect(posted[2].snapshotVersion).toBe(11);
      expect(devCells[1 * 4 + 1]).toBe(2);
    }
  });

  it('保留差分が上限超過(overflow)したときは初回全量で確定せず再取得完了後にのみ確定する', async ({
    onTestFinished,
  }) => {
    const firstGate = deferred<Response>();
    const secondGate = deferred<Response>();
    const fetchMock = vi
      .fn()
      .mockImplementationOnce(() => firstGate.promise)
      .mockImplementationOnce(() => secondGate.promise);
    vi.stubGlobal('fetch', fetchMock);
    onTestFinished(() => { vi.unstubAllGlobals(); });

    const devCells = new Uint8Array(16);
    const posted: Array<Record<string, unknown>> = [];
    const sync = createDevelopmentSync({
      getContext: () => ({
        boardWidth: 4,
        boardHeight: 4,
        bufferGen: 1,
        wsConnSeq: 1,
        sabEnabled: false,
        devCells,
      }),
      postMessage: (msg) => {
        posted.push(msg as Record<string, unknown>);
      },
    });

    sync.fetchSnapshot('/api/board/dev-snapshot', 1, 1, false, true);
    // 上限(512)超過まで差分を積む
    for (let i = 1; i <= 513; i++) {
      sync.handleDiff(makeDevDiff(BigInt(10 + i), [[1, 1, 2]]));
    }

    expect(posted.shift()?.type).toBe('devSnapshotUnsynced');
    const oldSnap = new Uint8Array(16);
    oldSnap[1 * 4 + 1] = 1;
    firstGate.resolve(makeSnapshotResponse(oldSnap, 10));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();

    // overflow時は devSnapshotReady(reconcileDeferred:true) と devSnapshotOverflow のみで確定しない
    expect(posted.map((m) => m.type)).toEqual(['devSnapshotReady', 'devSnapshotOverflow']);
    expect(posted[0].reconcileDeferred).toBe(true);

    // 再取得完了（差分なし）で reconcileDeferred: false の正式完了になる
    const newSnap = new Uint8Array(16);
    newSnap[1 * 4 + 1] = 2;
    secondGate.resolve(makeSnapshotResponse(newSnap, 523));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();

    expect(posted.map((m) => m.type)).toEqual([
      'devSnapshotReady',
      'devSnapshotOverflow',
      'devSnapshotReady',
    ]);
    expect(posted[2].reconcileDeferred).toBe(false);
    expect(devCells[1 * 4 + 1]).toBe(2);
  });

  it('閲覧用(authoritative=false)の開発度全量は reconcileDeferred:true かつ devSnapshotReconcileReady を出さない', async ({
    onTestFinished,
  }) => {
    const fetchGate = deferred<Response>();
    vi.stubGlobal('fetch', vi.fn().mockImplementationOnce(() => fetchGate.promise));
    onTestFinished(() => { vi.unstubAllGlobals(); });

    const devCells = new Uint8Array(16);
    const posted: Array<Record<string, unknown>> = [];
    const sync = createDevelopmentSync({
      getContext: () => ({
        boardWidth: 4,
        boardHeight: 4,
        bufferGen: 1,
        wsConnSeq: 1,
        sabEnabled: true,
        devCells,
      }),
      postMessage: (msg) => {
        posted.push(msg as Record<string, unknown>);
      },
    });

    sync.fetchSnapshot('/api/board/dev-snapshot', 1, 1, false, false);
    const snap = new Uint8Array(16);
    snap[0] = 3;
    fetchGate.resolve(makeSnapshotResponse(snap, 1));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();

    expect(posted.map((m) => m.type)).toEqual(['devSnapshotReady']);
    expect(posted[0].authoritative).toBe(false);
    expect(posted[0].reconcileDeferred).toBe(true);
    expect(devCells[0]).toBe(3);
  });

  it('0から1への初期設定は開発エフェクトを出さず、1以上からの増加のみ出す', () => {
    const devCells = new Uint8Array(16);
    devCells[2 * 4 + 2] = 1;
    const posted: Array<Record<string, unknown>> = [];
    const sync = createDevelopmentSync({
      getContext: () => ({
        boardWidth: 4,
        boardHeight: 4,
        bufferGen: 1,
        wsConnSeq: 1,
        sabEnabled: true,
        devCells,
      }),
      postMessage: (msg) => {
        posted.push(msg as Record<string, unknown>);
      },
    });

    sync.handleDiff(
      makeDevDiff(1n, [
        [1, 1, 1],
        [2, 2, 2],
      ])
    );

    expect(posted).toHaveLength(1);
    expect(posted[0].changes).toEqual([{ x: 2, y: 2, kind: 'development', amount: 1 }]);
    expect(devCells[1 * 4 + 1]).toBe(1);
    expect(devCells[2 * 4 + 2]).toBe(2);
  });
});

import { describe, expect, it, vi } from 'vitest';
import { CELL_BYTES } from './protocol';
import {
  CTRL_SEQ,
  readCachedRawSnapshot,
  createBoardBuffers,
  MAX_BOARD_SIZE,
  sabBeginWrite,
  sabEndWrite,
  sabLoadSeq,
  sabReadSeq,
  sabTrySnapshotRead,
} from './sab';

it('同一世代の盤面コピーを再利用し、書き込み後と盤面交換時には更新する', () => {
  const ctrl = new Int32Array(new SharedArrayBuffer(16));
  const rawCells = new Uint8Array([1]);
  const ref = { current: null };
  const read = (source = rawCells) => readCachedRawSnapshot({ ctrl, rawCells: source }, ref);
  expect(read()).toEqual({ ok: true, value: new Uint8Array([1]) });
  rawCells[0] = 2;
  expect(read()).toEqual({ ok: true, value: new Uint8Array([1]) });
  sabBeginWrite(ctrl);
  expect(read().ok).toBe(false);
  sabEndWrite(ctrl);
  expect(read()).toEqual({ ok: true, value: new Uint8Array([2]) });
  expect(read(new Uint8Array([3]))).toEqual({ ok: true, value: new Uint8Array([3]) });
});

describe('sab buffer allocation and SeqLock primitives', () => {
  it('createBoardBuffers allocates exact byte lengths for valid sizes and rejects invalid sizes', () => {
    const small = createBoardBuffers(1);
    expect(small.boardWidth).toBe(1);
    expect(small.rawCells.byteLength).toBe(CELL_BYTES);
    expect(small.gpuTex.byteLength).toBe(4);
    // 未ロード領域は海センチネル (0xFFFF) で初期化されること
    expect(Array.from(small.gpuTex)).toEqual([0, 0, 0xff, 0xff]);

    const std = createBoardBuffers(250);
    expect(std.boardHeight).toBe(250);
    expect(std.boardWidth).toBe(250);
    expect(std.rawCells.byteLength).toBe(250 * 250 * CELL_BYTES);
    expect(std.gpuTex.byteLength).toBe(250 * 250 * 4);

    // 長方形盤面 (1000×500)
    const rect = createBoardBuffers(1000, 500);
    expect(rect.boardHeight).toBe(500);
    expect(rect.boardWidth).toBe(1000);
    expect(rect.rawCells.byteLength).toBe(1000 * 500 * CELL_BYTES);
    expect(rect.gpuTex.byteLength).toBe(1000 * 500 * 4);
    expect(Array.from(rect.gpuTex.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);
    expect(Array.from(rect.gpuTex.slice(-4))).toEqual([0, 0, 0xff, 0xff]);

    for (const invalid of [0, -1, 1.5, MAX_BOARD_SIZE + 1, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(() => createBoardBuffers(invalid)).toThrow(RangeError);
      expect(() => createBoardBuffers(10, invalid)).toThrow(RangeError);
    }
  });

  it('sabBeginWrite / sabEndWrite / sabLoadSeq / sabReadSeq transition sequence numbers safely', () => {
    expect(sabLoadSeq(undefined)).toBe(0);
    expect(sabReadSeq(undefined)).toBe(0);
    sabBeginWrite(undefined);
    sabEndWrite(undefined);

    const ctrl = new Int32Array(new ArrayBuffer(16));
    expect(sabLoadSeq(ctrl)).toBe(0);
    sabBeginWrite(ctrl);
    expect(sabLoadSeq(ctrl)).toBe(1);
    expect(sabReadSeq(ctrl)).toBe(1);
    sabEndWrite(ctrl);
    expect(sabLoadSeq(ctrl)).toBe(2);
    expect(sabReadSeq(ctrl)).toBe(2);
  });

  it('sabTrySnapshotRead succeeds when uncontended and handles missing ctrl', () => {
    expect(sabTrySnapshotRead(undefined, () => 42)).toEqual({ ok: true, value: 42 });

    const ctrl = new Int32Array(new ArrayBuffer(16));
    expect(sabTrySnapshotRead(ctrl, () => 99)).toEqual({ ok: true, value: 99 });
  });

  it('sabTrySnapshotRead fails cleanly when writer keeps lock odd and retries on concurrent write', () => {
    const ctrl = new Int32Array(new ArrayBuffer(16));
    sabBeginWrite(ctrl); // seq = 1 (odd: writing)
    expect(sabTrySnapshotRead(ctrl, () => 123, 2)).toEqual({ ok: false });

    // 読み取り途中で別スレッドが書き込み完了（偶数 -> 次の偶数）したケースをシミュレート
    Atomics.store(ctrl, CTRL_SEQ, 2);
    let calls = 0;
    const res = sabTrySnapshotRead(
      ctrl,
      () => {
        calls += 1;
        if (calls === 1) {
          // 1回目の読み取り中に書込サイクル(+2)が発生した状況
          Atomics.add(ctrl, CTRL_SEQ, 2);
          return 'stale';
        }
        return 'consistent';
      },
      4
    );
    expect(calls).toBe(2);
    expect(res).toEqual({ ok: true, value: 'consistent' });
  });

  it('SharedArrayBuffer 確保のみ失敗した場合は非共有 ArrayBuffer へフォールバックし、両方失敗した場合は例外を投げる', () => {
    const origSelf = globalThis.self;
    const origSab = globalThis.SharedArrayBuffer;
    const origAb = globalThis.ArrayBuffer;
    try {
      vi.stubGlobal('self', { crossOriginIsolated: true });
      vi.stubGlobal(
        'SharedArrayBuffer',
        class FailingSab {
          constructor() {
            throw new RangeError('SAB allocation failed');
          }
        }
      );

      // SAB のみ失敗 → 非共有 ArrayBuffer にフォールバックし、海センチネルで初期化される
      const fallback = createBoardBuffers(2, 3);
      expect(fallback.sabEnabled).toBe(false);
      expect(fallback.ctrlBuffer).toBeUndefined();
      expect(fallback.ctrl).toBeUndefined();
      expect(fallback.fallbackRev).toBe(0);
      expect(fallback.rawCells.byteLength).toBe(2 * 3 * CELL_BYTES);
      expect(fallback.gpuTex.byteLength).toBe(2 * 3 * 4);
      expect(Array.from(fallback.gpuTex.slice(0, 4))).toEqual([0, 0, 0xff, 0xff]);

      // SAB と ArrayBuffer の両方失敗 → 例外を伝播させて呼び出し元が停止・案内できる
      vi.stubGlobal(
        'ArrayBuffer',
        class FailingAb {
          constructor() {
            throw new RangeError('ArrayBuffer allocation failed');
          }
        }
      );
      expect(() => createBoardBuffers(2, 3)).toThrow(RangeError);
    } finally {
      vi.stubGlobal('self', origSelf);
      vi.stubGlobal('SharedArrayBuffer', origSab);
      vi.stubGlobal('ArrayBuffer', origAb);
    }
  });
});

import { LogicChunkIndex } from '../../workers/logicChunkIndex';
import { expect, it, vi } from 'vitest';
import { createBoardBuffers } from '../../shared/sab';
import { type BatchEncirclementCacheState, checkLiveCellEncircledForBatch } from './liveEncirclement';

it('コピー中に毎回更新が入っても直前の確定盤面を保持する', () => {
  const board = createBoardBuffers(2);
  const ctrl = board.ctrl = new Int32Array(new SharedArrayBuffer(16));
  const state: BatchEncirclementCacheState = {
    scratchCopy: undefined, cache: undefined, cacheSeq: -1, minRefreshIntervalMs: 250,
  };
  const read = () => checkLiveCellEncircledForBatch(board, 2, 0, 0, new Map(), state);
  expect(read().ok).toBe(true);
  state.capturedAtMs = 0;
  board.rawCells[0] = 7;
  ctrl[0] += 2;
  const subarray = board.rawCells.subarray.bind(board.rawCells);
  const spy = vi.spyOn(board.rawCells, 'subarray').mockImplementation((start, end) => {
    ctrl[0] += 2;
    return subarray(start, end);
  });
  expect(read().ok).toBe(true);
  expect(spy).toHaveBeenCalledTimes(4);
  expect(state.scratchCopy?.[0]).toBe(0);
  spy.mockRestore();
  expect(read().ok).toBe(true);
  expect(state.scratchCopy?.[0]).toBe(7);
});

it('距離計算の索引は同じ盤面世代に限って再利用する', () => {
  const board = createBoardBuffers(2);
  const index = new LogicChunkIndex();
  index.ensure(board.rawCells, 2, 2);
  const distanceCache = { index, source: board.rawCells, ctrl: board.ctrl, seq: 0 };
  const state: BatchEncirclementCacheState = {
    scratchCopy: undefined, cache: undefined, cacheSeq: -1, distanceCache,
  };
  checkLiveCellEncircledForBatch(board, 2, 0, 0, new Map(), state);
  distanceCache.seq = state.cacheSeq;
  const resolve = () => state.cache?.resolveChunkIndex?.(board.rawCells, 2, 2);
  expect(resolve()?.factionChunks).toBe(index.factionChunks);
  distanceCache.seq += 2;
  expect(resolve()).toBeNull();
});

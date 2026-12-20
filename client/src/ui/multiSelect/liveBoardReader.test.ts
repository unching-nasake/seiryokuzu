import { expect, it, vi } from 'vitest';
import { createBoardBuffers } from '../../shared/sab';
import { LogicChunkIndex } from '../../workers/logicChunkIndex';
import {
  acquireSharedStableBoardSnapshot,
  readLiveCellFromBuffers,
  readLiveDistancesFromBuffers,
  type DistanceCache,
  type SharedStableBoardSnapshot,
} from './liveBoardReader';

it('支援元の中核は共同参戦している相手への隣接にだけ使える', () => {
  const board = createBoardBuffers(50);
  board.rawCells.set([1, 0, 1, 1, 2, 0, 0, 0, 1, 0, 1, 0, 3]);
  const read = () => readLiveCellFromBuffers(board, 1, 0, 1, undefined, undefined,
    undefined, undefined, { allies: { 3: [2] }, invitations: [] });
  expect(read()).toMatchObject({ adjacent: true, adjacentCore: true });
  board.rawCells[12] = 4;
  expect(read()?.adjacent).toBe(false);
});

it.each([true, false])('中核距離の索引と盤面を同期する SAB=%s', (shared) => {
  const board = createBoardBuffers(100);
  if (shared) {
    board.ctrl = new Int32Array(new SharedArrayBuffer(16));
    board.rawCells = new Uint8Array(new SharedArrayBuffer(board.rawCells.length));
  } else {
    board.ctrl = undefined;
  }
  const cache: DistanceCache = { index: new LogicChunkIndex() };
  const ensure = vi.spyOn(cache.index, 'ensure');
  const read = () => readLiveDistancesFromBuffers(board, 0, 0, 1, {
    cache, needCoreDist: true, coreThreshold: 0, minRefreshIntervalMs: 250,
  });
  board.rawCells.set([1, 0, 1, 1, 1], 80 * 8);
  expect(read().nearestCoreDist).toBe(80);
  expect(read().nearestCoreDist).toBe(80);
  expect(ensure).toHaveBeenCalledTimes(1);
  board.rawCells.set([1, 0, 1, 1, 1], 20 * 8);
  if (board.ctrl) {
    board.ctrl[0] = 2;
    expect(read().nearestCoreDist).toBe(80);
    cache.capturedAt = performance.now() - 251;
    board.ctrl[0] = 3;
    expect(read().nearestCoreDist).toBe(80);
    board.ctrl[0] = 4;
  } else {
    board.fallbackRev = 2;
    expect(read().nearestCoreDist).toBe(80);
    cache.capturedAt = performance.now() - 251;
  }
  expect(read().nearestCoreDist).toBe(20);
  expect(ensure).toHaveBeenCalledTimes(2);
  board.terrainRev = 3;
  board.rawCells[20 * 8 + 3] = 0;
  expect(read().nearestCoreDist).toBe(80);
});

it.each([true, false])('acquireSharedStableBoardSnapshot は同一版をコピーなしで共有し版更新後に再取得する SAB=%s', (shared) => {
  const board = createBoardBuffers(20);
  if (shared) {
    board.ctrl = new Int32Array(new SharedArrayBuffer(16));
    board.rawCells = new Uint8Array(new SharedArrayBuffer(board.rawCells.length));
  } else {
    board.ctrl = undefined;
  }
  const holder: SharedStableBoardSnapshot = { boardWidth: 0, boardHeight: 0, seq: -1 };
  const setSpy = vi.spyOn(Uint8Array.prototype, 'set');
  const first = acquireSharedStableBoardSnapshot(holder, board, 20, 20, board.rawCells.length);
  expect(first.ok).toBe(true);
  const copiesAfterFirst = setSpy.mock.calls.length;
  expect(copiesAfterFirst).toBe(1);

  const second = acquireSharedStableBoardSnapshot(holder, board, 20, 20, board.rawCells.length);
  expect(second.ok).toBe(true);
  if (first.ok && second.ok) {
    expect(second.data).toBe(first.data);
  }
  expect(setSpy.mock.calls.length).toBe(copiesAfterFirst);

  if (board.ctrl) {
    board.ctrl[0] = 2;
  } else {
    board.fallbackRev = 2;
  }
  const third = acquireSharedStableBoardSnapshot(holder, board, 20, 20, board.rawCells.length);
  expect(third.ok).toBe(true);
  expect(setSpy.mock.calls.length).toBe(copiesAfterFirst + 1);
  setSpy.mockRestore();
});

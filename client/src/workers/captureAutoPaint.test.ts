import { expect, it, vi } from 'vitest';
import { CELL_BYTES } from '../shared/protocol';
import { sabBeginWrite, sabEndWrite } from '../shared/sab';
import { captureAutoPaint } from './captureAutoPaint';

it('構造化複製後も確定版につき1回だけコピーし、別盤面と旧世代を拒否する', () => {
  const request = clusterRequest();
  const board = { ...request.cluster, captureId: 42, terrainRev: 1 };
  const capture = () => captureAutoPaint(structuredClone({ ...request, cluster: board }), board);
  const original = Uint8Array.prototype.set;
  let copies = 0;
  const spy = vi.spyOn(Uint8Array.prototype, 'set').mockImplementation(function (this: Uint8Array, data, offset) {
    if (data === board.rawCells) copies++;
    original.call(this, data, offset);
  });
  try {
    for (let i = 0; i < 10; i++) expect(capture()).toMatchObject({ capturedCells: 6 });
    expect(copies).toBe(1);
    sabBeginWrite(board.ctrl);
    board.rawCells[4 + CELL_BYTES] = 2;
    sabEndWrite(board.ctrl);
    expect(capture()).toMatchObject({ capturedCells: 5 });
    expect(copies).toBe(2);
    const old = structuredClone({ ...request, cluster: board });
    expect(captureAutoPaint(old, { ...board, captureId: 43 })).toBeNull();
    expect(captureAutoPaint(old, { ...board, terrainRev: 2 })).toBeNull();
  } finally {
    spy.mockRestore();
  }
});

function clusterRequest(boardWidth = 2, boardHeight = 3) {
  const rawCells = new Uint8Array(new SharedArrayBuffer(boardWidth * boardHeight * CELL_BYTES));
  const ctrl = new Int32Array(new SharedArrayBuffer(16));
  for (let off = 0; off < rawCells.length; off += CELL_BYTES) {
    rawCells[off] = 1;
    rawCells[off + 4] = 1;
  }
  return {
    existingTargets: { cells: [], rects: [] },
    snapshot: null,
    cluster: { rawCells, ctrl, boardWidth, boardHeight, x: 0, y: 0, factionId: 1 },
  };
}

it('非共有盤面ではWorkerの確定コピーを使わず現行の配列から取り込む', () => {
  const req = clusterRequest();
  const cluster = { ...req.cluster, ctrl: undefined, rawCells: req.cluster.rawCells.slice() };
  const read = vi.fn(() => null);
  const capture = () => captureAutoPaint({ ...req, cluster }, undefined, read);
  expect(capture()).toMatchObject({ capturedCells: 6 });
  cluster.rawCells[CELL_BYTES + 4] = 2;
  expect(capture()).toMatchObject({ capturedCells: 5 });
  expect(read).not.toHaveBeenCalled();
});

it('共有盤面の更新中はキャプチャを断り、更新後は確定した領土を取り込む', () => {
  const request = clusterRequest();
  sabBeginWrite(request.cluster.ctrl);
  expect(captureAutoPaint(request)).toContain('盤面更新中');
  request.cluster.rawCells[4] = 2;
  sabEndWrite(request.cluster.ctrl);
  request.cluster.y = 1;
  expect(captureAutoPaint(request)).toMatchObject({ capturedCells: 5, truncatedCells: 0 });
});

it('他勢力のマスからはキャプチャできない', () => {
  const request = clusterRequest();
  request.cluster.factionId = 2;
  expect(captureAutoPaint(request)).toContain('自勢力の領土マス');
});

it('52,000マスを超える塊は矩形ドラッグへ誘導する', () => {
  expect(captureAutoPaint(clusterRequest(260, 201))).toContain('矩形ドラッグ');
});

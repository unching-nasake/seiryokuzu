import { expect, it } from 'vitest';
import { CELL_BYTES } from '../shared/protocol';
import { sabBeginWrite, sabEndWrite } from '../shared/sab';
import { captureAutoPaint } from './captureAutoPaint';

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

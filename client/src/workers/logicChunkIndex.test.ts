import { describe, expect, it } from 'vitest';
import { CELL_BYTES } from '../shared/protocol';
import {
  CHUNK_SIZE,
  findNearestOwnedDistanceInChunks,
  LogicChunkIndex,
} from './logicChunkIndex';

function setCell(
  buf: Uint8Array,
  sz: number,
  x: number,
  y: number,
  opts: { land: boolean; fid?: number; isCore?: boolean }
): void {
  const off = (y * sz + x) * CELL_BYTES;
  buf[off] = opts.land ? 1 : 0;
  buf[off + 3] = opts.isCore ? 1 : 0;
  const fid = opts.land ? (opts.fid ?? 0) : 0;
  buf[off + 4] = fid & 0xff;
  buf[off + 5] = (fid >> 8) & 0xff;
}

describe('LogicChunkIndex', () => {
  it('盤面走査で領土チャンクと中核チャンクを正しく構築・無効化できる', () => {
    const sz = 100; // 2x2 チャンク (CHUNK_SIZE=50)
    const cells = new Uint8Array(sz * sz * CELL_BYTES);
    setCell(cells, sz, 10, 10, { land: true, fid: 1, isCore: true }); // chunk 0
    setCell(cells, sz, 11, 10, { land: true, fid: 1, isCore: false }); // chunk 0
    setCell(cells, sz, 60, 60, { land: true, fid: 2, isCore: true }); // chunk 3
    setCell(cells, sz, 70, 10, { land: false, fid: 3, isCore: true }); // 海マスは無視

    const idx = new LogicChunkIndex(CHUNK_SIZE);
    idx.ensure(cells, sz);

    expect(idx.valid).toBe(true);
    expect(idx.boardWidth).toBe(100);
    expect(idx.factionChunks.get(1)).toEqual(new Set([0]));
    expect(idx.factionCoreChunks.get(1)).toEqual(new Set([0]));
    expect(idx.chunkFactions[0].get(1)).toBe(2);
    expect(idx.chunkCores[0].get(1)).toBe(1);
    expect(idx.factionChunks.get(2)).toEqual(new Set([3]));
    expect(idx.factionChunks.get(3)).toBeUndefined();

    idx.invalidate();
    expect(idx.valid).toBe(false);
    expect(idx.boardWidth).toBe(0);
    expect(idx.chunkFactions).toEqual([]);
    expect(idx.factionChunks.size).toBe(0);
  });

  it('領土獲得・奪取・中核喪失・海マス化の差分更新結果がフル再構築と一致する', () => {
    const sz = 100;
    const cps = Math.ceil(sz / CHUNK_SIZE);
    const cells = new Uint8Array(sz * sz * CELL_BYTES);
    setCell(cells, sz, 5, 5, { land: true, fid: 1, isCore: true }); // chunk 0
    setCell(cells, sz, 55, 5, { land: true, fid: 2, isCore: false }); // chunk 1

    const idx = new LogicChunkIndex(CHUNK_SIZE);
    idx.ensure(cells, sz);

    const patch = new Uint8Array(CELL_BYTES);
    const applyPatch = (x: number, y: number, opts: { land: boolean; fid?: number; isCore?: boolean }) => {
      setCell(patch, 1, 0, 0, opts);
      const off = (y * sz + x) * CELL_BYTES;
      idx.applyCellDelta(x, y, cps, cells, off, patch, 0);
      cells.set(patch, off);
    };

    // 空き陸マスへ新規領土獲得 + 中核化 (chunk 2)
    applyPatch(5, 55, { land: true, fid: 1, isCore: true });
    // F1 が F2 の (55, 5) を奪取し、F2 は chunk 1 から消滅
    applyPatch(55, 5, { land: true, fid: 1, isCore: false });
    // F1 の (5, 5) が中核喪失し、そのまま海マス化 -> chunk 0 から F1 消滅
    applyPatch(5, 5, { land: true, fid: 1, isCore: false });
    applyPatch(5, 5, { land: false, fid: 0, isCore: false });

    const rebuilt = new LogicChunkIndex(CHUNK_SIZE);
    rebuilt.ensure(cells, sz);

    expect(idx.factionChunks).toEqual(rebuilt.factionChunks);
    expect(idx.factionCoreChunks).toEqual(rebuilt.factionCoreChunks);
    expect(idx.chunkFactions).toEqual(rebuilt.chunkFactions);
    expect(idx.chunkCores).toEqual(rebuilt.chunkCores);
    expect(idx.factionChunks.get(2)).toBeUndefined();
    expect(idx.factionCoreChunks.get(1)).toEqual(new Set([2]));
  });

  it('findNearestOwnedDistanceInChunks は保有チャンクのみ距離順走査し最短距離と cutoff を返す', () => {
    const sz = 150;
    const cells = new Uint8Array(sz * sz * CELL_BYTES);
    setCell(cells, sz, 120, 120, { land: true, fid: 1, isCore: true });
    setCell(cells, sz, 40, 10, { land: true, fid: 1, isCore: true });
    setCell(cells, sz, 15, 10, { land: true, fid: 1, isCore: false });

    const idx = new LogicChunkIndex(CHUNK_SIZE);
    idx.ensure(cells, sz);

    // (10, 10) から最も近い中核は (40, 10) なので距離 30（通常領土 (15,10) は coreOnly=true で無視）
    expect(
      findNearestOwnedDistanceInChunks(
        cells,
        sz,
        10,
        10,
        1,
        idx.factionCoreChunks.get(1),
        true,
        CHUNK_SIZE
      )
    ).toBe(30);

    // coreOnly=false なら (15, 10) までの距離 5
    expect(
      findNearestOwnedDistanceInChunks(
        cells,
        sz,
        10,
        10,
        1,
        idx.factionChunks.get(1),
        false,
        CHUNK_SIZE
      )
    ).toBe(5);

    // 中核なし勢力は -1
    expect(
      findNearestOwnedDistanceInChunks(cells, sz, 10, 10, 99, idx.factionCoreChunks.get(99), true)
    ).toBe(-1);
  });

  it('長方形盤面 (120x60) で chunksX×chunksY のチャンク構築と距離探索が正しく動作する', () => {
    const bw = 120; // chunksX = 3
    const bh = 60;  // chunksY = 2
    const cells = new Uint8Array(bw * bh * CELL_BYTES);
    setCell(cells, bw, 110, 55, { land: true, fid: 1, isCore: true }); // chunk (2, 1) -> id = 1*3+2 = 5
    setCell(cells, bw, 10, 5, { land: true, fid: 2, isCore: false });  // chunk (0, 0) -> id = 0

    const idx = new LogicChunkIndex(CHUNK_SIZE);
    idx.ensure(cells, bw, bh);

    expect(idx.valid).toBe(true);
    expect(idx.boardWidth).toBe(bw);
    expect(idx.boardHeight).toBe(bh);
    expect(idx.chunkFactions.length).toBe(6);
    expect(idx.factionCoreChunks.get(1)).toEqual(new Set([5]));
    expect(
      findNearestOwnedDistanceInChunks(
        cells,
        bw,
        100,
        50,
        1,
        idx.factionCoreChunks.get(1),
        true,
        CHUNK_SIZE,
        undefined,
        bh
      )
    ).toBe(10);
  });
});

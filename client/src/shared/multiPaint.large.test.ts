import { packSelection, unpackSelection } from './multiPaint/selectionTransfer';
import { it, expect } from 'vitest';
import { collectRectAddCells, planMultiSelectExecution } from './multiPaint';
import { baseParams, createLandBoard, setCell } from './multiPaint.testHelpers';
import { LogicChunkIndex, planDistances } from '../workers/logicChunkIndex';
import { planMultiSelectChunks } from './multiPaint/planner';

it('10万マスまで矩形の順序を保ち、隣接する空き地を計画できる', () => {
  const board = createLandBoard(1000);
  setCell(board, 1000, 0, 100, { factionId: 1, layers: 1, isCore: true });
  for (const n of [10_000, 50_000, 100_000]) {
    const { cells } = collectRectAddCells(0, 100 - n / 1000, 999, 99, 1000, new Set(), n);
    const selection = new Map(cells.map(c => [c.y * 1000 + c.x, c]));
    const packed = packSelection(selection);
    const received = unpackSelection(structuredClone(packed, { transfer: [packed.buffer] }));
    // 唯一の領土兼中核からの距離を直接計算し、Worker の距離索引と切り離して検証する。
    const distance = (x: number, y: number) => Math.max(x, 100 - y);
    const plan = planMultiSelectExecution(board, 1000, received, baseParams(), distance, distance);
    expect(received[0]).toEqual(cells[0]);
    expect(received[n - 1]).toEqual(cells[n - 1]);
    expect(plan.executable[0]).toMatchObject({ x: 0, y: 99 });
    expect(plan.executable.length).toBe(n);
  }
}, 30000);

it('転送時に色未指定・解除・パレットの両端を区別する', () => {
  const cells = [{ x: 3, y: 4 }, { x: 1, y: 4, colorId: null },
    { x: 2, y: 4, colorId: 0 }, { x: 0, y: 4, colorId: 255 }];
  expect(unpackSelection(packSelection(new Map(cells.map(c => [c.x, c]))))).toStrictEqual(cells);
});

it('実Workerの距離場はAP不足でも北側10万件の費用と順序を保つ', () => {
  const board = createLandBoard(1000).subarray(0, 500000 * 8);
  setCell(board, 1000, 0, 100, { factionId:1, layers:1, isCore:true });
  const cells = collectRectAddCells(0, 0, 999, 99, 1000, new Set()).cells;
  const index = new LogicChunkIndex();
  index.ensure(board, 1000, 500);
  const run = (count:number) => {
    const distances = planDistances(board, 1000, 500, index, count);
    const start = performance.now();
    const plan = planMultiSelectExecution(board, 1000, cells,
      baseParams({ initialCoreRemaining:0, availableAp:0 }), distances.owned, distances.core, 500);
    console.log('core', count, performance.now()-start, distances.scannedCells);
    expect(plan.insufficientAp).toBe(true);
    expect(plan.coreDistancePenaltyCount).toBeGreaterThan(0);
    if (count) expect(distances.scannedCells).toBe(500000);
    return [plan.totalCostAp, ...plan.executable.map(c => c.key * 100000 + c.costAp)];
  };
  expect(run(100000)).toEqual(run(0));
}, 30000);

it('複数勢力・多数中核・盤面更新後の距離がチャンク探索と一致する', () => {
  const board = createLandBoard(80);
  for (let k = 0; k < 6400; k += 17)
    setCell(board, 80, k%80, Math.floor(k/80), { factionId:1+k%2, isCore:k%3 !== 0 });
  for (const fid of [1, 2]) {
    setCell(board, 80, 0, 0, { factionId:fid, isCore:true });
    const index = new LogicChunkIndex();
    const a = planDistances(board, 80, 80, index, 100000);
    const b = planDistances(board, 80, 80, index, 1);
    for (let k = 0; k < 6400; k += 11) {
      const x = k%80, y = Math.floor(k/80);
      expect(a.core(x,y,fid)).toBe(b.core(x,y,fid));
      expect(a.owned(x,y,fid)).toBe(b.owned(x,y,fid));
    }
  }
});

it('分離沿岸の同点と距離を従来計画と照合し、AP不足の10万件も計画する', () => {
  const width = 1000, height = 500;
  const board = new Uint8Array(width * height * 8);
  setCell(board, width, 0, 0, { factionId:1, layers:1, isCore:true });
  const cells = Array.from({ length:100000 }, (_, i) => {
    const x = (i%499+1)*2, y = Math.floor(i/499)*2;
    setCell(board, width, x, y, {});
    return { x,y };
  });
  const run = (n:number, indexed:boolean, mixed = false) => {
    const start = performance.now();
    const d = planDistances(board,width,height,new LogicChunkIndex(),n);
    const stats = { evaluations:0 };
    const selection = cells.slice(0,n);
    if (mixed) selection[n-1] = { x:0, y:0 };
    const job = planMultiSelectChunks(board,width,selection,
      baseParams({ availableAp:0, initialCoreRemaining:0 }),d.owned,d.core,height,indexed,stats);
    let res = job.next();
    while (!res.done) res = job.next();
    console.log('coast', n, indexed, stats.evaluations, performance.now()-start);
    const claims = mixed ? n-1 : n;
    expect(stats.evaluations).toBe(indexed ? 2*claims : claims*(claims+1)/2);
    expect(res.value.executable.length).toBe(n);
    return res.value;
  };
  expect(run(1000,true,true)).toEqual(run(1000,false,true));
  expect(run(100000,true,true).insufficientAp).toBe(true);
  expect(run(1000,true)).toEqual(run(1000,false));
  for (const n of [10000,50000,100000]) expect(run(n,true).insufficientAp).toBe(true);
}, 60000);

it.each([false, true])('別海域への開港・旧中核・同費用の選択順を従来計画と照合する 復活=%s', restore => {
  const width = 80;
  const board = new Uint8Array(width * width * 8);
  setCell(board, width, 0, 0, { factionId:1, layers:1, isCore:true });
  for (let x=0; x<width; x++) setCell(board,width,x,40,{});
  const cells = [{ x:39, y:40 }];
  if (restore) setCell(board,width,39,40,{ oldCoreFaction:1, oldCoreTtl:3 });
  for (let k=0; k<200; k++) {
    const x = (k%10)*8, y = 3+Math.floor(k/10)*4;
    setCell(board,width,x,y,{});
    cells.unshift({ x,y });
  }
  const run = (indexed:boolean) => {
    const d = planDistances(board,width,width,new LogicChunkIndex(),cells.length);
    const job = planMultiSelectChunks(board,width,cells,baseParams({ initialCoreRemaining:0 }),
      d.owned,d.core,width,indexed);
    let res = job.next();
    while (!res.done) res = job.next();
    return res.value;
  };
  const actual = run(true);
  expect(actual).toEqual(run(false));
  expect(actual.executable.some(c => c.y > 40)).toBe(restore);
});

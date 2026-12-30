import { packSelection, unpackSelection } from './multiPaint/selectionTransfer';
import { it, expect } from 'vitest';
import { collectRectAddCells, iterateMultiSelectExecutionSteps, planMultiSelectExecution } from './multiPaint';
import { baseParams, createLandBoard, setCell } from './multiPaint.testHelpers';
import { LogicChunkIndex, planDistances } from '../workers/logicChunkIndex';
import { planMultiSelectChunks } from './multiPaint/planner';

it('10万マスの1→100は10万回の送信で990万層分を精算する', () => {
  const board = createLandBoard(1000);
  const cells = collectRectAddCells(0, 0, 999, 99, 1000, new Set(), 100_000).cells;
  for (const { x, y } of cells) setCell(board, 1000, x, y, { factionId: 1, layers: 1, isCore: x === 0 });
  const plan = planMultiSelectExecution(board, 1000, cells,
    baseParams({ targetLayers: 100, maxLayers: 100, availableAp: 9_900_000 }), () => 0);
  expect(plan.totalActionCount).toBe(100_000);
  expect(plan.totalCostAp).toBe(9_900_000);
  let sent = 0, cost = 0;
  for (const step of iterateMultiSelectExecutionSteps(plan.executable, plan.targetLayers)) {
    sent++;
    cost += step.stepCostAp;
  }
  expect([sent, cost]).toEqual([plan.totalActionCount, plan.totalCostAp]);
}, 30000);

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

it('支援国が距離場の上限を超えても北側10万件で生セルを繰り返し読まない', () => {
  const board = createLandBoard(1000).subarray(0, 500000 * 8);
  const sources = [[0,100], [0,499], [1,499], [2,499], [999,499]];
  sources.forEach(([x,y],i) => setCell(board,1000,x,y,{ factionId:i+1, layers:1, isCore:true }));
  const cells = collectRectAddCells(0,0,999,99,1000,new Set()).cells;
  const params = baseParams({ initialCoreRemaining:0, availableAp:0,
    support:{ allies:{ 0:[2,3,4,5] }, invitations:[] } });
  const index = new LogicChunkIndex();
  index.ensure(board,1000,500);
  const d = planDistances(board,1000,500,index,cells.length);
  const start = performance.now();
  const plan = planMultiSelectExecution(board,1000,cells,params,d.owned,d.core,500);
  console.log('overflow', d.scannedCells, performance.now()-start);
  expect(d.scannedCells).toBeLessThanOrEqual(2002500);
  const exact = (x:number,y:number,fid:number) =>
    Math.max(Math.abs(x-sources[fid-1][0]), Math.abs(y-sources[fid-1][1]));
  const reference = planMultiSelectExecution(board,1000,cells,params,exact,exact,500);
  expect(plan.totalCostAp).toBe(reference.totalCostAp);
  expect(plan.executable.length).toBe(100000);
  expect(plan.executable.every((c,i) => {
    const r = reference.executable[i];
    return c.key === r.key && c.coreDistance === r.coreDistance && c.costAp === r.costAp &&
      c.supportOwner === r.supportOwner;
  })).toBe(true);
}, 30000);

it('距離場の上限を超えた勢力の領土と中核を区別し、同盟変更・差分・盤面交換を反映する', () => {
  const width = 80;
  const board = createLandBoard(width);
  for (let fid = 1; fid <= 6; fid++) {
    setCell(board,width,fid,0,{ factionId:fid, isCore:true });
    setCell(board,width,70,fid,{ factionId:fid });
  }
  setCell(board,width,79,79,{ factionId:6, isCore:true });
  for (let y = 1; y <= 79; y++) setCell(board,width,Math.min(y,77),y,{ factionId:1, layers:1 });
  const index = new LogicChunkIndex();
  const run = (cells:Uint8Array, allies:number[]) => {
    const d = planDistances(cells,width,width,index,100000);
    const ref = planDistances(cells,width,width,index,0);
    for (let fid = 1; fid <= 6; fid++) {
      for (const [x,y] of [[78,79],[70,fid],[0,0],[49,50],[79,79]]) {
        expect(d.core(x,y,fid)).toBe(ref.core(x,y,fid));
        expect(d.owned(x,y,fid)).toBe(ref.owned(x,y,fid));
      }
    }
    const params = baseParams({ initialCoreRemaining:0,
      costConfig:{ ...baseParams().costConfig!, core_distance_threshold:0 },
      support:{ allies:{ 0:allies }, invitations:[] } });
    const plan = planMultiSelectExecution(cells,width,[{ x:78, y:79 }],params,d.owned,d.core);
    expect(plan).toEqual(planMultiSelectExecution(cells,width,[{ x:78, y:79 }],params,ref.owned,ref.core));
    return plan.executable[0].coreDistance;
  };
  expect(run(board,[2,3,4,5,6])).toBe(1);
  expect(run(board,[2,3,4,5])).toBe(79);
  const off = (79*width+79)*8;
  const patch = board.slice(off,off+8);
  patch[3] = 0;
  index.applyCellDelta(79,79,2,board,off,patch,0);
  board.set(patch,off);
  expect(run(board,[2,3,4,5,6])).toBe(79);
  const next = board.slice();
  setCell(next,width,75,79,{ factionId:5, isCore:true });
  index.invalidate();
  expect(run(next,[2,3,4,5,6])).toBe(3);
});

it('南端に密集する4番目の勢力の中核は北側10万件から座標を総当たりしない', () => {
  const board = createLandBoard(1000).subarray(0, 500000 * 8);
  for (let fid = 1; fid <= 3; fid++) {
    setCell(board,1000,fid-1,100,{ factionId:fid, layers:1, isCore:true });
  }
  for (let y = 451; y < 500; y++) {
    for (let x = 0; x < 1000; x++) setCell(board,1000,x,y,{ factionId:4, layers:1, isCore:true });
  }
  const index = new LogicChunkIndex();
  index.ensure(board,1000,500);
  const d = planDistances(board,1000,500,index,100000);
  const start = performance.now();
  for (let fid = 1; fid <= 3; fid++) d.core(0,0,fid);
  let errors = 0;
  for (let y = 0; y < 100; y++) {
    for (let x = 0; x < 1000; x++) {
      if (d.core(x,y,4) !== 451-y) errors++;
    }
  }
  console.log('dense', d.scannedCells, d.positionComparisons, performance.now()-start);
  expect(errors).toBe(0);
  expect(d.scannedCells).toBeLessThanOrEqual(1550000);
  expect(d.positionComparisons).toBeLessThan(1000000);
}, 120000);

it('密集地の外接矩形に穴があり、中核と領土の範囲が異なっても距離が一致する', () => {
  const board = createLandBoard(80);
  for (let fid = 1; fid <= 3; fid++) setCell(board,80,fid,0,{ factionId:fid, isCore:true });
  for (let y = 25; y < 80; y++) {
    for (let x = 5; x < 80; x++) {
      if ((x+y)%7) setCell(board,80,x,y,{ factionId:4, isCore:y >= 30 && x%3 !== 0 });
    }
  }
  const index = new LogicChunkIndex();
  const d = planDistances(board,80,80,index,100000);
  const ref = planDistances(board,80,80,index,0);
  for (let fid = 1; fid <= 3; fid++) d.core(0,0,fid);
  for (let y = 0; y < 80; y += 3) {
    for (let x = 0; x < 80; x += 3) {
      expect(d.owned(x,y,4)).toBe(ref.owned(x,y,4));
      expect(d.core(x,y,4)).toBe(ref.core(x,y,4));
    }
  }
});

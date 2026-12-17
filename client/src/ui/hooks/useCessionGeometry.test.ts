import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from '../testFakeDom';
import { useCessionGeometry } from './useCessionGeometry';
import { expect, it, vi } from 'vitest';
import { analyzeCession } from './cessionAnalysis';
import { summarizeCessionSelection } from '../../shared/cession';
import { CELL_BYTES } from '../../shared/protocol';
import { createBoardBuffers, sabBeginWrite, sabEndWrite } from '../../shared/sab';

it('地形の再読込で海域が分断されたら直接隣接する割譲先だけを残す', () => {
  const buf = createBoardBuffers(6, 1);
  const { rawCells, ctrl } = buf;
  // 左から勢力2、自勢力、海3マス、勢力3
  for (const [x, id] of [[0, 2], [1, 1], [5, 3]]) {
    rawCells[x * CELL_BYTES] = 1;
    rawCells[x * CELL_BYTES + 4] = id;
  }
  const candidates = () => {
    const result = analyzeCession({ ...buf, faction: 1, direction: 'offer' });
    if (!result) throw new Error('盤面を取得できません');
    return summarizeCessionSelection(
      result.cells, 6, new Set([1]), 1, result.totalsByFaction.get(1), result.seaCache, 1
    ).adjacentFactionIds;
  };
  expect(candidates()).toEqual([2, 3]);

  sabBeginWrite(ctrl);
  rawCells[3 * CELL_BYTES] = 1;
  sabEndWrite(ctrl);
  buf.terrainRev = 1;
  expect(candidates()).toEqual([2]);
});

it('書き込み競合時は結果を返さず、再試行で最新の領土を集計する', () => {
  const input = { ...createBoardBuffers(2, 1), ctrl: new Int32Array(new SharedArrayBuffer(4)),
    faction: 1, direction: 'request' as const };
  sabBeginWrite(input.ctrl);
  expect(analyzeCession(input)).toBeNull();
  input.rawCells.set([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1, 2]);
  sabEndWrite(input.ctrl);
  const result = analyzeCession(input);
  expect(result?.ids).toEqual([2]);
  expect(result?.totalsByFaction.get(2)).toEqual({ totalTerritory: 1, totalCores: 1 });
});

it('要求先を切り替えるための各勢力の領土・中核を同じ盤面から取得できる', () => {
  const buf = createBoardBuffers(5, 1);
  for (const [x, id] of [2, 1, 3, 3, 0].entries()) {
    buf.rawCells.set([1, 0, 0, x === 3 ? 1 : 0, id], x * CELL_BYTES);
  }
  const result = analyzeCession({ ...buf, faction: 1, direction: 'request' });
  expect(result?.ids).toEqual([2, 3]);
  expect(result?.totalsByFaction).toEqual(new Map([
    [2, { totalTerritory: 1, totalCores: 0 }],
    [3, { totalTerritory: 2, totalCores: 1 }],
  ]));
});

it('集計中の更新はまとめて処理し、地形変更後に旧Workerの応答を採用しない', ({ onTestFinished }) => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  const workers: TestWorker[] = [];
  class TestWorker {
    constructor() { workers.push(this); }
    postMessage = vi.fn();
    terminate = vi.fn();
    onmessage!: (event: { data: ReturnType<typeof analyzeCession> }) => void;
  }
  vi.stubGlobal('Worker', TestWorker);
  onTestFinished(() => {
    render(null, root);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });
  const buf = createBoardBuffers(2, 1);
  const result = analyzeCession({ ...buf, faction: 1, direction: 'offer' });
  let snapshot: ReturnType<typeof useCessionGeometry> = null;
  function Host({ seq }: { seq: number }) {
    snapshot = useCessionGeometry(buf, 1, seq >= 4 ? 'request' : 'offer', seq, 0);
    return null;
  }
  const update = (seq: number) => act(() => render(h(Host, { seq }), root));
  update(1);
  vi.advanceTimersByTime(0);
  const first = workers[0];
  update(2);
  update(3);
  expect(first.postMessage).toHaveBeenCalledOnce();
  act(() => first.onmessage({ data: result }));
  expect(snapshot).toBe(result);
  vi.advanceTimersByTime(1000);
  expect(first.postMessage).toHaveBeenCalledOnce();
  if (buf.ctrl) Atomics.add(buf.ctrl, 0, 2);
  else buf.fallbackRev = (buf.fallbackRev ?? 0) + 1;
  update(0);
  vi.advanceTimersByTime(0);
  expect(first.postMessage).toHaveBeenCalledTimes(2);
  update(4);
  expect(workers).toHaveLength(1);
  act(() => first.onmessage({ data: result }));
  expect(snapshot).toBeNull();
  vi.advanceTimersByTime(0);
  expect(first.postMessage).toHaveBeenLastCalledWith(expect.objectContaining({ direction: 'request' }));
  const request = analyzeCession({ ...buf, faction: 1, direction: 'request' }, null);
  act(() => first.onmessage({ data: request }));
  expect(snapshot).toBe(request);
  expect(request?.seaCache.seaRegionIds).toBe(result?.seaCache.seaRegionIds);
  buf.terrainRev = 1;
  update(5);
  expect(first.terminate).toHaveBeenCalledOnce();
  act(() => first.onmessage({ data: result }));
  expect(snapshot).toBeNull();
  vi.advanceTimersByTime(0);
  expect(workers[1].postMessage).toHaveBeenCalledOnce();
});

import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { FakeDocument } from '../testFakeDom';
import { bumpGeography } from '../../shared/sab';
import { useCessionGeometry } from './useCessionGeometry';
import { expect, it, vi } from 'vitest';
import { analyzeCession } from './cessionAnalysis';
import { CessionSelectionIndex, summarizeCessionSelection } from '../../shared/cession';
import { CELL_BYTES } from '../../shared/protocol';
import { createBoardBuffers, sabBeginWrite, sabEndWrite } from '../../shared/sab';

it('非SABのWorker失敗後は同じ配列でも地理変更だけで解析を更新する', ({ onTestFinished }) => {
  vi.useFakeTimers();
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  vi.stubGlobal('document', doc);
  vi.stubGlobal('Worker', class {
    onerror!: () => void;
    postMessage() { this.onerror(); }
    terminate() {}
  });
  onTestFinished(() => { render(null, root); vi.useRealTimers(); vi.unstubAllGlobals(); });
  const buf = { ...createBoardBuffers(2, 1), ctrl: undefined, sabEnabled: false,
    rawCells: new Uint8Array(2 * CELL_BYTES), geographyRev: 1 };
  buf.rawCells.set([1, 1, 1, 0, 1, 0, 0, 0, 1, 2, 1, 0, 2]);
  let result: ReturnType<typeof useCessionGeometry> = null;
  function Host({ seq }: { seq: number }) {
    result = useCessionGeometry(buf, 1, 'offer', seq, 0);
    return null;
  }
  const read = () => result;
  const update = (seq: number) => {
    act(() => render(h(Host, { seq }), root));
    act(() => { vi.advanceTimersByTime(1000); });
    return read();
  };
  const selection = (state: NonNullable<ReturnType<typeof useCessionGeometry>>) => {
    const index = new CessionSelectionIndex(state.cells, 2, 1, 1, state.seaCache);
    const spans = index.update(new Set([0]), [0]);
    return { spans, ...index.summary(state.totalsByFaction.get(1)!) };
  };
  const first = update(1);
  expect(selection(first!)).toMatchObject({ spans: [[0, 0, 0]], adjacentFactionIds: [2], selectedCoreCount: 0 });
  expect(first?.totalsByFaction.get(1)?.totalTerritory).toBe(1);
  buf.rawCells[1]++;
  expect(update(2)).toBe(first);
  buf.rawCells[3] = 1;
  buf.geographyRev++;
  expect(selection(update(3)!)).toMatchObject({ selectedCoreCount: 1 });
  buf.rawCells[4] = 2;
  buf.geographyRev++;
  expect(selection(update(4)!)).toMatchObject({ selectedCount: 0, spans: [], adjacentFactionIds: [] });
});

it('地形の再読込で海域が分断されたら直接隣接する割譲先だけを残す', () => {
  const buf = createBoardBuffers(6, 1);
  const { rawCells, ctrl } = buf;
  // 左から勢力2、自勢力、海3マス、勢力3
  for (const [x, id] of [[0, 2], [1, 1], [5, 3]]) {
    rawCells[x * CELL_BYTES] = 1;
    rawCells[x * CELL_BYTES + 4] = id;
  }
  const candidates = () => {
    const result = analyzeCession({ ...buf, faction: 1, direction: 'offer', rev: 0 });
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
    faction: 1, direction: 'request' as const, rev: 0 };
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
  const result = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: 0 });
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
  const result = analyzeCession({ ...buf, faction: 1, direction: 'offer', rev: 0 });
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
  const request = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: buf.ctrl ? Atomics.load(buf.ctrl, 0) : buf.fallbackRev ?? 0 }, null);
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

it('R1(非隣接)の遅れたWorker応答がR2(隣接回復)後に届いても有効な下書きを上書きせず、最新盤面で本当に無効なら反映する', ({ onTestFinished }) => {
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

  const buf = createBoardBuffers(3, 1);
  const setCell = (x: number, terrain: number, fid: number) => {
    const off = x * CELL_BYTES;
    buf.rawCells[off] = terrain;
    buf.rawCells[off + 4] = fid & 0xff;
    buf.rawCells[off + 5] = (fid >> 8) & 0xff;
  };
  const bump = () => {
    if (buf.ctrl) Atomics.add(buf.ctrl, 0, 2);
    else buf.fallbackRev = (buf.fallbackRev ?? 0) + 1;
  };

  // R0: 勢力1と勢力2が隣接
  setCell(0, 1, 1);
  setCell(1, 1, 2);
  setCell(2, 0, 0);
  let snapshot: ReturnType<typeof useCessionGeometry> = null;
  function Host({ seq }: { seq: number }) {
    snapshot = useCessionGeometry(buf, 1, 'request', seq, 0);
    return null;
  }
  const update = (seq: number) => act(() => render(h(Host, { seq }), root));

  update(1);
  vi.advanceTimersByTime(0);
  const w = workers[0];
  const getSnapshot = () => snapshot;
  const r0 = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: buf.fallbackRev ?? 0 });
  act(() => w.onmessage({ data: r0 }));
  expect(getSnapshot()?.ids).toEqual([2]);

  // R1: 一時的に非隣接（WorkerはR1で採取）
  bump();
  setCell(1, 0, 0);
  const r1Rev = buf.ctrl ? Atomics.load(buf.ctrl, 0) : buf.fallbackRev ?? 0;
  update(2);
  vi.advanceTimersByTime(1000);
  expect(w.postMessage).toHaveBeenCalledTimes(2);
  const r1 = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: r1Rev });
  expect(r1?.ids).toEqual([]);

  // R2: 隣接が回復
  bump();
  setCell(1, 1, 2);
  const r2Rev = buf.ctrl ? Atomics.load(buf.ctrl, 0) : buf.fallbackRev ?? 0;
  update(3);

  // R1応答が遅れて到着 → R2と不一致なので採用せず、R0(隣接あり)を維持しつつ最新R2を取り直す
  act(() => w.onmessage({ data: r1 }));
  expect(getSnapshot()?.ids).toEqual([2]);
  vi.advanceTimersByTime(16);
  expect(w.postMessage).toHaveBeenCalledTimes(3);
  const r2 = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: r2Rev });
  act(() => w.onmessage({ data: r2 }));
  expect(getSnapshot()?.ids).toEqual([2]);
  expect(getSnapshot()?.rev).toBe(r2Rev);

  // R3: 本当に非隣接で確定した最新応答なら反映する
  bump();
  setCell(1, 0, 0);
  const r3Rev = buf.ctrl ? Atomics.load(buf.ctrl, 0) : buf.fallbackRev ?? 0;
  update(4);
  vi.advanceTimersByTime(1000);
  expect(w.postMessage).toHaveBeenCalledTimes(4);
  const r3 = analyzeCession({ ...buf, faction: 1, direction: 'request', rev: r3Rev });
  act(() => w.onmessage({ data: r3 }));
  expect(getSnapshot()?.ids).toEqual([]);
  expect(getSnapshot()?.rev).toBe(r3Rev);

  // Worker がコピーした直後に色だけが更新されても、候補を確定できる。
  if (buf.ctrl) bumpGeography(buf.ctrl);
  else buf.geographyRev = r3Rev + 1;
  setCell(1, 1, 2);
  update(5);
  vi.advanceTimersByTime(1000);
  const last = analyzeCession(w.postMessage.mock.calls.at(-1)![0]);
  buf.rawCells[1]++;
  bump();
  act(() => w.onmessage({ data: last }));
  expect(getSnapshot()?.ids).toEqual([2]);
  update(6);
  vi.advanceTimersByTime(2000);
  expect(w.postMessage).toHaveBeenCalledTimes(5);
});

it('urgent 指定時はクールダウンを待たずに再解析を開始する', ({ onTestFinished }) => {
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
  const result = analyzeCession({ ...buf, faction: 1, direction: 'offer', rev: 0 });
  function Host({ seq, urgent }: { seq: number; urgent: boolean }) {
    useCessionGeometry(buf, 1, 'offer', seq, 0, urgent);
    return null;
  }
  act(() => render(h(Host, { seq: 1, urgent: false }), root));
  vi.advanceTimersByTime(0);
  const w = workers[0];
  act(() => w.onmessage({ data: result }));
  expect(w.postMessage).toHaveBeenCalledTimes(1);

  if (buf.ctrl) Atomics.add(buf.ctrl, 0, 2);
  else buf.fallbackRev = (buf.fallbackRev ?? 0) + 1;
  act(() => render(h(Host, { seq: 2, urgent: false }), root));
  vi.advanceTimersByTime(50);
  expect(w.postMessage).toHaveBeenCalledTimes(1);

  act(() => render(h(Host, { seq: 2, urgent: true }), root));
  vi.advanceTimersByTime(0);
  expect(w.postMessage).toHaveBeenCalledTimes(2);
});

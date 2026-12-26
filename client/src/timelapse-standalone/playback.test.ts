import { expect, it, vi } from 'vitest';
import { computeFactionLabelAnchors } from '../shared/factionLabels';
import { LAYER_HEATMAP_VALUE_MIN_ZOOM as threshold } from '../shared/layerHeatmap';
import { enqueueSnapshotLabels, finishSnapshotLabels, createLabelQueue, labelOwners, needsFrameAnchors, needsLayerData, restoreFrame } from './playback';

it('実行中と最新の保留だけを残し、旧応答で二重送信しない', () => {
  const jobs = new Map();
  const sent: number[] = [];
  for (const id of [1, 2, 3]) {
    enqueueSnapshotLabels(jobs, id, { frameId: id, deferApply: true, start: () => sent.push(id) });
  }
  expect([...jobs.keys()]).toEqual([1, 3]);
  finishSnapshotLabels(jobs, 1, 3);
  finishSnapshotLabels(jobs, 1, 3);
  expect(sent).toEqual([1, 3]);
});

it('連続シークでは最後だけを待機し、破棄時に実行中の要求も解除する', async () => {
  const worker = { postMessage: vi.fn(), terminate: vi.fn() } as unknown as Worker;
  const queue = createLabelQueue(() => worker);
  const raw = new Uint8Array(8);
  const first = queue.run(raw, 1, 1, 10);
  expect(queue.run(raw, 1, 1, 10)).toBe(first);
  const skipped = queue.run(raw, 1, 1);
  const last = queue.run(raw, 1, 1);
  expect(await first).toBeNull();
  expect(await skipped).toBeNull();
  expect(worker.postMessage).toHaveBeenCalledTimes(1);
  worker.onmessage!(new MessageEvent('message', { data: [1] }));
  expect(worker.postMessage).toHaveBeenCalledTimes(2);
  worker.onmessage!(new MessageEvent('message', { data: [] }));
  expect(await last).toEqual([]);
  const active = queue.run(raw, 1, 1);
  queue.dispose();
  expect(await active).toBeNull();
  expect(worker.terminate).toHaveBeenCalledOnce();
});

it('停止したWorkerの期限切れ後に最新要求を開始し、古いエラーや応答を無視する', async () => {
  vi.useFakeTimers();
  const make = () => ({ postMessage: vi.fn(), terminate: vi.fn() }) as unknown as Worker;
  const workers = [make(), make(), make()];
  let next = 0;
  const queue = createLabelQueue(() => workers[next++]);
  const raw = new Uint8Array(8);
  try {
    const first = queue.run(raw, 1, 1, 1);
    const lateError = workers[0].onerror!;
    const lateMessage = workers[0].onmessage!;
    const second = queue.run(raw, 1, 1, 2);
    expect(await first).toBeNull();
    vi.advanceTimersToNextTimer();
    expect(workers[0].terminate).toHaveBeenCalledOnce();
    expect(workers[1].postMessage).toHaveBeenCalledOnce();
    lateError.call(workers[0], new Event('error') as ErrorEvent);
    lateMessage.call(workers[0], new MessageEvent('message', { data: [1] }));
    expect(workers[1].terminate).not.toHaveBeenCalled();
    workers[1].onmessage!(new MessageEvent('message', { data: [2] }));
    expect(await second).toEqual([2]);
    const third = queue.run(raw, 1, 1, 3);
    workers[1].onmessageerror!(new MessageEvent('messageerror'));
    await expect(third).rejects.toBeDefined();
    const timed = queue.run(raw, 1, 1, 4);
    vi.advanceTimersToNextTimer();
    await expect(timed).rejects.toThrow(/タイムアウト/);
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    queue.dispose();
    vi.useRealTimers();
  }
});

it('海と16ビット勢力IDを含む長方形のラベルが生盤面と一致する', () => {
  const raw = new Uint8Array(32 * 16 * 8);
  for (let i = 0; i < raw.length; i += 8) raw.set([i % 40 ? 1 : 0, 0, 0, 0, 2, 1], i);
  const expected = computeFactionLabelAnchors(raw, 32, undefined, undefined, 16);
  expect(labelOwners(raw).byteLength).toBe(raw.byteLength / 4);
  expect(expected.length).toBeGreaterThan(0);
  expect(computeFactionLabelAnchors(labelOwners(raw), 32, undefined, undefined, 16)).toEqual(expected);
});

it('拡大時に対象フレームが未展開のときだけ層情報を復元する', () => {
  expect(needsLayerData(2, threshold - 1, 2, 1)).toBe(false);
  expect(needsLayerData(2, threshold, 2, 1)).toBe(true);
  expect(needsLayerData(2, threshold, 2, 2)).toBe(false);
  expect(needsLayerData(1, threshold, 2)).toBe(false);
});

it('WebGL復旧時に直前のフレームと勢力・同盟情報を復元して再描画する', () => {
  const renderer = { uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn(), requestRender: vi.fn() };
  const dirty = { current: false };
  const gpu = new Uint8Array(24);
  const alliances = [{ id: 1, name: '北盟', color_id: 3, members: [1, 2] }];
  restoreFrame(renderer, { gpu, boardWidth: 3, boardHeight: 2 }, [], dirty, alliances);
  expect(renderer.uploadFullBoard).toHaveBeenCalledWith(gpu, 3, undefined, 2);
  expect(renderer.updateFactionMetadata).toHaveBeenCalledWith([], 0, new Set(), alliances, undefined, [], undefined);
  expect(dirty.current).toBe(true);
  expect(renderer.requestRender).toHaveBeenCalledOnce();

  // 保護国関係と勢力名マップがある場合は復元時にそのまま渡す
  renderer.updateFactionMetadata.mockClear();
  const prot = [{ suzerain_faction_id: 1, protectorate_faction_id: 2 }];
  const names = new Map([[1, '宗主'], [2, '保護']]);
  restoreFrame(renderer, { gpu, boardWidth: 3, boardHeight: 2 }, [], dirty, alliances, prot, names);
  expect(renderer.updateFactionMetadata).toHaveBeenCalledWith([], 0, new Set(), alliances, undefined, prot, names);

  // 旧録画など同盟履歴・保護国履歴を省略した場合は空配列として復元する
  renderer.updateFactionMetadata.mockClear();
  restoreFrame(renderer, { gpu, boardWidth: 3, boardHeight: 2 }, [], dirty);
  expect(renderer.updateFactionMetadata).toHaveBeenCalledWith([], 0, new Set(), [], undefined, [], undefined);
});

it('平和→交戦→平和のシークと設定変更で必要なフレームだけアンカーを要求する', () => {
  const frames = [{wars: []}, {wars: [{}]}, {wars: [], protectorates: [{}]}];
  expect(frames.map(d => needsFrameAnchors(false, true, 0, d))).toEqual([false,true,false]);
  expect(frames.map(d => needsFrameAnchors(false, false, 6, d))).toEqual([false,false,true]);
  expect(frames.every(d => needsFrameAnchors(true, false, 0, d))).toBe(true);
  const worker = { postMessage: vi.fn(), terminate: vi.fn() } as unknown as Worker;
  const queue = createLabelQueue(() => worker);
  const raw = new Uint8Array(1000 * 500 * 8);
  for (const [id, frame] of frames.entries()) {
    if (!needsFrameAnchors(false, true, 0, frame)) continue;
    void queue.run(raw, 1000, 500, id);
    worker.onmessage!(new MessageEvent('message', {data: []}));
  }
  expect(worker.postMessage).toHaveBeenCalledOnce();
  queue.dispose();
});

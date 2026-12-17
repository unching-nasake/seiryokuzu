import { expect, it, vi } from 'vitest';
import { computeFactionLabelAnchors } from '../shared/factionLabels';
import { LAYER_HEATMAP_VALUE_MIN_ZOOM as threshold } from '../shared/layerHeatmap';
import { enqueueSnapshotLabels, finishSnapshotLabels, createLabelQueue, labelOwners, needsLayerData, restoreFrame } from './playback';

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

it('WebGL復旧時に直前のフレームと勢力を復元して再描画する', () => {
  const renderer = { uploadFullBoard: vi.fn(), updateFactionMetadata: vi.fn(), requestRender: vi.fn() };
  const dirty = { current: false };
  const gpu = new Uint8Array(24);
  restoreFrame(renderer, { gpu, boardWidth: 3, boardHeight: 2 }, [], dirty);
  expect(renderer.uploadFullBoard).toHaveBeenCalledWith(gpu, 3, undefined, 2);
  expect(renderer.updateFactionMetadata).toHaveBeenCalledWith([], 0, new Set());
  expect(dirty.current).toBe(true);
  expect(renderer.requestRender).toHaveBeenCalledOnce();
});

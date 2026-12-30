import { mapDisplayReady } from '../liveMapImage';
import { handleFactionMemberServerEvent } from './serverEvent/factionMemberEvents';
import { createMockDeps } from './processServerEvent.testHelpers';
import { handleLifecycleNotificationServerEvent } from './serverEvent/lifecycleEvents';
import { afterEach, expect, it, vi } from 'vitest';
import { api, ApiError } from '../../shared/api';
import { createFactionDisplaySync } from './factionDisplay';

const rows = [{ id: 1, name: '初名', color_id: 2 }];
const result = { generation: '2:3', rows };

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it('ハイライト解除の根拠は現行世代で確定した一覧に限る', async () => {
  vi.spyOn(api, 'listFactionDisplay').mockResolvedValue(result);
  const sync = createFactionDisplaySync(() => {});
  sync.acceptBoard('2:3');
  const shown = new Map([[1, rows[0]]]);
  expect(sync.ready('2:3', new Map())).toBe(false);
  sync.refresh();
  await Promise.resolve();
  expect(sync.ready('2:3', shown)).toBe(true);
  expect(sync.ready('2:3', new Map())).toBe(false);
  sync.acceptDetails(rows);
  expect(sync.ready('2:3', shown)).toBe(true);
  sync.change(() => []);
  expect(sync.ready('2:3', new Map())).toBe(true);
  expect(sync.ready('2:4', new Map())).toBe(false);
});

it('経済一覧が未着でも盤面受理時に先着した名称と色を渡し、改名・滅亡を反映する', async () => {
  const publish = vi.fn();
  const request = vi.spyOn(api, 'listFactionDisplay').mockResolvedValue(result);
  const sync = createFactionDisplaySync(publish);
  sync.refresh();
  sync.refresh();
  await Promise.resolve();
  expect(publish).not.toHaveBeenCalled();
  sync.acceptBoard('2:3');
  expect(request).toHaveBeenCalledTimes(1);
  expect(publish).toHaveBeenLastCalledWith(rows);
  sync.change(list => list.map(f => ({ ...f, name: '改名', color_id: 3 })));
  expect(publish).toHaveBeenLastCalledWith([{ id: 1, name: '改名', color_id: 3 }]);
  request.mockResolvedValue({ ...result, rows: [] });
  sync.change(list => list.filter(f => f.id !== 1));
  expect(publish).toHaveBeenLastCalledWith([]);
});

it('初回503の再試行は集約し、成功時に解除、連続失敗時も4回まで', async () => {
  vi.useFakeTimers();
  const publish = vi.fn();
  const busy = new ApiError(503, 'busy');
  const request = vi.spyOn(api, 'listFactionDisplay').mockRejectedValueOnce(busy).mockResolvedValue(result);
  const sync = createFactionDisplaySync(publish);
  sync.acceptBoard('2:3');
  sync.refresh();
  await vi.advanceTimersByTimeAsync(249);
  sync.refresh();
  expect(request).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(publish).toHaveBeenLastCalledWith(rows);
  expect(vi.getTimerCount()).toBe(0);
  request.mockClear().mockRejectedValue(busy);
  sync.refresh();
  await vi.runAllTimersAsync();
  expect(request).toHaveBeenCalledTimes(5);
});

it.each(['2:4', '3:3'])('切替前の応答は同じ勢力IDの新しい表示を上書きしない %s', async generation => {
  let resolve!: (value: typeof result) => void;
  const next = [{ id: 1, name: '新勢力', color_id: 5 }];
  vi.spyOn(api, 'listFactionDisplay').mockImplementationOnce(() => new Promise(r => { resolve = r; }))
    .mockResolvedValue({ generation, rows: next });
  const publish = vi.fn();
  const sync = createFactionDisplaySync(publish);
  sync.acceptBoard('2:3');
  sync.refresh();
  const signal = vi.mocked(api.listFactionDisplay).mock.calls[0][0];
  sync.acceptBoard(generation);
  expect(signal?.aborted).toBe(true);
  await Promise.resolve();
  resolve(result);
  await Promise.resolve();
  expect(publish).toHaveBeenLastCalledWith(next);
  expect(publish).not.toHaveBeenCalledWith(rows);
});

it('詳細一覧反映後や破棄後は遅れた軽量応答を使わない', async () => {
  vi.spyOn(api, 'listFactionDisplay').mockResolvedValue(result);
  const publish = vi.fn();
  const sync = createFactionDisplaySync(publish);
  sync.acceptBoard('2:3');
  sync.refresh();
  sync.acceptDetails(rows);
  await Promise.resolve();
  expect(publish).toHaveBeenLastCalledWith(null);
  sync.refresh();
  sync.cancel();
  await Promise.resolve();
  expect(publish).not.toHaveBeenCalledWith(rows);
});

it.each([true, false])('通知欠落時に同世代の旧名称を失効する（盤面待ち %s）', async waiting => {
  vi.useFakeTimers();
  const publish = vi.fn();
  const sync = createFactionDisplaySync(publish);
  const next = [{ id: 1, name: '新名', color_id: 4 }];
  let resolve!: (value: typeof result) => void;
  const request = vi.spyOn(api, 'listFactionDisplay')
    .mockImplementationOnce(() => new Promise(r => { resolve = r; }))
    .mockResolvedValue({ ...result, rows: next });
  if (!waiting) sync.acceptBoard('2:3');
  sync.refresh();
  if (waiting) {
    resolve(result);
    await Promise.resolve();
  }
  const deps = {
    changeFactionDisplay: sync.change, listFactionsGenRef: { current: 1 },
    onlineCountFromWsRef: { current: true }, scheduleJitteredMetadataRefresh: vi.fn(),
    setFactionRefreshSeq: vi.fn(), scheduleNotifReconnectFetch: vi.fn(),
  };
  for (let i = 0; i < 2; i++) {
    handleLifecycleNotificationServerEvent({ type: 'metadata_resync_required' }, deps as never);
  }
  resolve(result);
  sync.acceptBoard('2:3');
  await vi.advanceTimersByTimeAsync(100);
  sync.refreshForMetadata();
  expect(request).toHaveBeenCalledTimes(2);
  expect(publish).not.toHaveBeenCalledWith(rows);
  expect(publish).toHaveBeenLastCalledWith(next);
});

it('連続建国と独立を即時反映し、古いGETを拒否して最後の1回で不足を補う', async () => {
  vi.useFakeTimers();
  const publish = vi.fn();
  const sync = createFactionDisplaySync(publish);
  const deps = createMockDeps({ changeFactionDisplay: sync.change });
  const added = [2, 3, 4].map(id => ({ id, name: '国' + id, color_id: id + 1 }));
  const all = [...rows, ...added, { id: 5, name: '補完', color_id: 7 }];
  let resolve!: (value: typeof result) => void;
  const get = vi.spyOn(api, 'listFactionDisplay')
    .mockImplementationOnce(() => new Promise(r => { resolve = r; }))
    .mockResolvedValue({ ...result, rows: all });
  sync.acceptBoard('2:3');
  sync.acceptDetails(rows);
  sync.refresh();
  for (const f of added) {
    handleFactionMemberServerEvent({ type: f.id === 3 ? 'faction_seceded' : 'faction_created',
      faction_id: f.id, name: f.name, color_id: f.color_id, leader_user_id: 80 }, deps);
    await vi.advanceTimersByTimeAsync(40);
    expect(publish).toHaveBeenLastCalledWith([...rows, ...added.slice(0, f.id - 1)]);
  }
  resolve(result);
  await vi.advanceTimersByTimeAsync(59);
  expect(get).toHaveBeenCalledTimes(1);
  expect(publish).toHaveBeenLastCalledWith([...rows, ...added]);
  await vi.advanceTimersByTimeAsync(1);
  expect(get).toHaveBeenCalledTimes(2);
  expect(publish).toHaveBeenLastCalledWith(all);
});

it('表示待ちの空配列と確定済み一覧を区別し保存連打を集約する', async () => {
  const sync = createFactionDisplaySync(() => {});
  const get = vi.spyOn(api, 'listFactionDisplay').mockResolvedValue({generation:'1:2', rows: []});
  sync.acceptBoard('1:2');
  expect(sync.ready('1:2', new Map())).toBe(false);
  for (let i=0; i<10; i++) sync.ensure();
  await Promise.resolve();
  expect(sync.ready('1:2', new Map())).toBe(true);
  expect(sync.ready('1:3', new Map())).toBe(false);
  expect(sync.ready('1:2', new Map([[1, { id: 1, name: '別名', color_id: 2 }]]))).toBe(false);
  sync.ensure();
  expect(get).toHaveBeenCalledOnce();
});

it('盤面とアンカー先着時は名前・代表色が必要な保存だけ軽量一覧とGPU反映を待つ', async () => {
  let release!: (v: typeof result) => void;
  vi.spyOn(api, 'listFactionDisplay').mockImplementation(() => new Promise(resolve => { release = resolve; }));
  const sync = createFactionDisplaySync(() => {});
  sync.acceptBoard('2:3');
  sync.refresh();
  const shown = new Map([[1, { ...rows[0] }]]);
  let applied = false;
  const ready = (mode: number, names = false, showBorders = true) => mapDisplayReady(mode, names,
    sync.ready('2:3', shown), shown, { hasAppliedFactionColors: () => applied }, showBorders);
  expect(ready(0)).toBe(true);
  expect(ready(0, true)).toBe(false);
  for (const mode of [2, 5, 7]) expect(ready(mode)).toBe(false);
  // ヒートマップは国境・勢力名がともにOFFなら勢力配色を待たない
  for (const mode of [2, 7]) expect(ready(mode, false, false)).toBe(true);
  for (const mode of [2, 7]) expect(ready(mode, true, false)).toBe(false);
  for (const mode of [1, 3, 4, 5, 6]) expect(ready(mode, false, false)).toBe(false);
  release(result);
  await Promise.resolve();
  expect(ready(0, true)).toBe(true);
  for (const mode of [2, 5, 7]) expect(ready(mode)).toBe(false);
  applied = true;
  for (const mode of [1, 2, 3, 5, 7]) expect(ready(mode)).toBe(true);
  sync.acceptDetails(rows.map(row => ({ ...row })));
  expect(ready(5)).toBe(true);
  sync.change(list => list.map(row => ({ ...row, name: '変更後' })));
  expect(ready(0, true)).toBe(false);
});

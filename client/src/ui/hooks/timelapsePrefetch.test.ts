import { afterEach, expect, it, vi } from 'vitest';
import { TimelapsePrefetch } from './timelapsePrefetch';

const frames = Array.from({ length: 12 }, (_, id) => ({
  id, board_width: 4, board_height: 4, tick_number: id, created_at: '',
}));
const season = {
  season_id: 1, season_number: 1, start_unix: 0, end_unix: 1, max_layers: 10, assimilation_required_ticks: 10,
};
const entry = () => ({ gpu: new Uint8Array(64), raw: new Uint8Array(128), boardWidth: 4, boardHeight: 4 });
const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
afterEach(() => vi.unstubAllGlobals());

it.each([1, 2, 4, 8])('%d倍速の先読みを同時2通信までに抑え、範囲内の取得を再利用する', async speed => {
  const load = vi.fn(async () => entry());
  const queue = new TimelapsePrefetch(load, () => false);
  queue.update(frames, 0, speed, season, new Map());
  expect(load).toHaveBeenCalledTimes(Math.min(2, speed));
  await flush();
  expect(load).toHaveBeenCalledTimes(speed);
  expect(queue.take(frames[1], season)).toBeDefined();
  queue.update(frames, 1, speed, season, new Map());
  await flush();
  expect(load).toHaveBeenCalledTimes(speed + 1);
  queue.reset();
});

it('大盤面では2枚に制限し、シーク時と終了時に不要な通信を中止する', async () => {
  const large = frames.map(frame => ({ ...frame, board_width: 1000, board_height: 1000 }));
  const signals: AbortSignal[] = [];
  const queue = new TimelapsePrefetch(async (_, __, signal) => {
    signals.push(signal);
    return entry();
  }, () => false);
  queue.update(large, 0, 8, season, new Map());
  await flush();
  expect(signals).toHaveLength(2);
  queue.update(large, 8, 8, season, new Map());
  expect(signals.map(signal => signal.aborted)).toEqual([true, true, false, false]);
  expect(queue.take(large[1], season)).toBeUndefined();
  queue.reset();
  await flush();
  expect(signals.every(signal => signal.aborted)).toBe(true);
});

it('必要なコマだけ勢力名を先行計算し、表示側へ結果を引き渡す', async () => {
  const post = vi.fn();
  const terminate = vi.fn();
  vi.stubGlobal('Worker', class {
    onmessage?: (event: { data: unknown[] }) => void;
    terminate = terminate;
    postMessage() { post(); this.onmessage?.({ data: [] }); }
  });
  const queue = new TimelapsePrefetch(async () => entry(), id => id === 2);
  queue.update(frames, 0, 2, season, new Map());
  await flush();
  expect(post).toHaveBeenCalledTimes(1);
  expect((await queue.take(frames[1], season)?.result)?.labels).toBeUndefined();
  expect((await queue.take(frames[2], season)?.result)?.labels).toEqual([]);
  queue.reset();
  expect(terminate).toHaveBeenCalledOnce();
});

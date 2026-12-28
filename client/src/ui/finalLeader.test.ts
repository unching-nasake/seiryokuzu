import { afterEach, expect, it, vi } from 'vitest';
import { api } from '../shared/api';
import { loadFinalLeader } from './finalLeader';

afterEach(() => { vi.restoreAllMocks(); });

it('凍結後の一覧確定時にだけ同じ盤面の首位を通知する', async () => {
  const show = vi.fn();
  let release!: (rows: Awaited<ReturnType<typeof api.listFactions>>) => void;
  const get = vi.spyOn(api, 'listFactions').mockImplementation(() => new Promise(resolve => { release = resolve; }));
  const rows = [{ name: 'B', season_id: 1, map_generation: 2, territory_count: 8 }] as Awaited<ReturnType<typeof api.listFactions>>;
  for (const [board, connected] of [['1:2', true], ['1:3', true], ['1:2', false]] as const) {
    let live = true;
    const pending = loadFinalLeader(board, () => live, show);
    if (get.mock.calls.length === 1) expect(show).not.toHaveBeenCalled();
    live = connected;
    release(rows);
    await pending;
  }
  get.mockRejectedValueOnce(new Error('503'));
  await loadFinalLeader('1:2', () => true, show);
  expect(show).toHaveBeenCalledExactlyOnceWith(rows[0]);
});

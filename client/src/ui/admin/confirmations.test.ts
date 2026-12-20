import { afterEach, expect, it, vi } from 'vitest';
import { confirmExpiredSeasons, confirmMapReset } from './confirmations';

afterEach(() => vi.unstubAllGlobals());

it('登録数ゼロだけはサーバーでの再確認を条件に確認入力を省略する', () => {
  const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValue(true);
  const prompt = vi.fn().mockReturnValueOnce('reset').mockReturnValueOnce('RESET');
  vi.stubGlobal('window', { confirm, prompt });
  expect(confirmMapReset(0)).toEqual({ require_empty_users: true });
  expect(confirm).not.toHaveBeenCalled();
  expect(confirmMapReset(undefined)).toBeNull();
  expect(confirm).toHaveBeenCalledWith(expect.stringContaining('今期の行動ログとタイムラプス'));
  expect(confirm).toHaveBeenCalledWith(expect.stringContaining('管理者セッションと過去のシーズンの行動ログ・タイムラプスは残ります'));
  expect(prompt).not.toHaveBeenCalled();
  expect(confirmMapReset(1)).toBeNull();
  expect(confirmMapReset(1)).toEqual({ require_empty_users: false });
});

it('今期と保存対象を除き、削除確認したシーズンだけを返す', () => {
  const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
  vi.stubGlobal('window', { confirm });
  const seasons = [9, 7, 5].map(id => ({ season_id: id, season_number: id, start_unix: 0 }));
  expect(confirmExpiredSeasons(seasons, 0)).toEqual([]);
  expect(confirmExpiredSeasons(seasons, 2)).toEqual([]);
  expect(confirm).not.toHaveBeenCalled();
  expect(confirmExpiredSeasons(seasons, 1)).toBeNull();
  expect(confirmExpiredSeasons(seasons, 1)).toEqual([5]);
  expect(confirm.mock.calls[0][0]).toContain('#5');
  expect(confirm.mock.calls[0][0]).not.toContain('#7');
});

it('番号と開幕日が同じシーズンも削除対象を内部IDで区別する', () => {
  const confirm = vi.fn(() => true);
  vi.stubGlobal('window', { confirm });
  const seasons = [8, 7, 6, 5].map(id => ({ season_id: id, season_number: 1, start_unix: 0 }));
  expect(confirmExpiredSeasons(seasons, 1)).toEqual([6, 5]);
  expect(confirm).toHaveBeenCalledWith(expect.stringContaining('ID 6'));
  expect(confirm).toHaveBeenCalledWith(expect.stringContaining('ID 5'));
});

import { expect, it } from 'vitest';
import { accessPeriods, accessTicks, accessWindow, historyNotice, resolveAccessEnd, summarize } from './AdminAccessTab';

it('停止中の未計測と接続0人を別々の分として保持する', () => {
  const rows = accessWindow({ start_unix: 60, peaks: [2, null, 0] }, null);
  expect(rows.map(({ unix, count }) => [unix, count])).toEqual([[60, 2], [120, null], [180, 0]]);
});

it('最新60分とそれ以前を重複なく分け、更新中も過去の表示時刻を維持する', () => {
  const stats = { start_unix: 0, peaks: Array.from({ length: 62 }, (_, i) => i) };
  const latest = accessWindow(stats, null);
  expect(latest).toHaveLength(60);
  expect(latest[0]).toEqual({ unix: 120, count: 2, label: '01/01 09:02' });
  stats.peaks.push(62);
  expect(accessWindow(stats, latest[0].unix).map(row => row.count)).toEqual([0, 1]);
});

it('計測分だけで最大と同率件数を求め、全欠測と全0を区別する', () => {
  const peaks = Array(60).fill(null);
  expect(summarize(peaks)).toEqual({ peak: null, ties: 0, coverage: '0/60分' });
  peaks[12] = 0;
  expect(summarize(peaks)).toEqual({ peak: 0, ties: 1, coverage: '1/60分' });
  expect(summarize(peaks.fill(0))).toEqual({ peak: 0, ties: 60, coverage: '60/60分' });
  expect(summarize([2, null, 1, 2]).ties).toBe(2);
});

it('24区間の両端を同じ整数尺度で比較し、履歴の範囲外は含めない', () => {
  const peaks = Array(1440).fill(null);
  peaks[0] = 2;
  peaks[1439] = 15;
  const periods = accessPeriods({ start_unix: 0, peaks });
  expect(periods).toHaveLength(24);
  expect(periods[0].label).toContain('最大15人　計測1/60分');
  expect(periods[23]).toEqual({ end: 3600, label: '01/01 09:00〜09:59　最大2人　計測1/60分' });
  expect(accessPeriods({ start_unix: 0, peaks: peaks.slice(0, 61) })[1].label).toContain('計測1/1分');
  expect(accessTicks(peaks)).toEqual([16, 12, 8, 4, 0]);
  expect(accessTicks([null])).toEqual([1, 0]);
  expect(accessTicks([0])).toEqual([1, 0]);
});

it('長時間停止後に現在の1分しかない場合は履歴の範囲だけを案内する', () => {
  const stats = { start_unix: 86400, peaks: [0] };
  expect(historyNotice(stats)).toBe('01/02 09:00 より前のデータはありません。');
  expect(accessPeriods(stats)[0].label).toContain('最大0人　計測1/1分');
  expect(historyNotice({ ...stats, peaks: Array(1440).fill(0) })).toBeNull();
});

it('過去の選択が失効して最新区間だけになったら、その後の更新も追従する', () => {
  const stats = { start_unix: 86400, peaks: [0] };
  const end = resolveAccessEnd(3600, stats.start_unix, accessPeriods(stats));
  expect(end).toBeNull();
  expect(accessWindow(stats, end).map(row => row.count)).toEqual([0]);
  stats.peaks.push(3);
  expect(accessWindow(stats, end).map(row => row.count)).toEqual([0, 3]);
});

it('選択の終了時刻が履歴の先頭に達したら、残っている最古の過去区間へ移る', () => {
  const stats = { start_unix: 3600, peaks: Array.from({ length: 121 }, (_, i) => i) };
  const periods = accessPeriods(stats);
  const end = resolveAccessEnd(3600, stats.start_unix, periods);
  expect(end).toBe(periods[2].end);
  expect(accessWindow(stats, end).map(row => row.count)).toEqual([0]);
  expect(resolveAccessEnd(7200, stats.start_unix, periods)).toBe(7200);
  expect(resolveAccessEnd(null, stats.start_unix, periods)).toBeNull();
});

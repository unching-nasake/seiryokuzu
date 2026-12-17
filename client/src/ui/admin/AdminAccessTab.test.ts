import { expect, it } from 'vitest';
import { accessWindow } from './AdminAccessTab';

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

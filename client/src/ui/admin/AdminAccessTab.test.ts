import { expect, it } from 'vitest';
import {
  accessTicks,
  accessWindow,
  bucketAccessRows,
  formatUnitLabel,
  historyNotice,
  jstInputToUnix,
  MAX_HISTORY_MINUTES,
  pickAutoBucketMinutes,
  pickChartBucketMinutes,
  resolveAccessEnd,
  summarize,
  unixToJstInput,
} from './AdminAccessTab';

it('停止中の未計測と接続0人を別々の分として保持する', () => {
  const rows = accessWindow({ start_unix: 60, peaks: [2, null, 0] }, null, 60);
  expect(rows.map(({ unix, count }) => [unix, count])).toEqual([[60, 2], [120, null], [180, 0]]);
});

it('指定した表示幅で最新と過去を重複なく分け、更新中も過去の終了時刻を維持する', () => {
  const stats = { start_unix: 0, peaks: Array.from({ length: 62 }, (_, i) => i) };
  const latest = accessWindow(stats, null, 60);
  expect(latest).toHaveLength(60);
  expect(latest[0]).toEqual({ unix: 120, count: 2, label: '01/01 09:02' });
  stats.peaks.push(62);
  expect(accessWindow(stats, latest[0].unix, 60).map(row => row.count)).toEqual([0, 1]);
  expect(accessWindow(stats, null, 5).map(row => row.count)).toEqual([58, 59, 60, 61, 62]);
});

it('計測分だけで最大と同率件数を求め、全欠測と全0を区別する', () => {
  const peaks = Array(60).fill(null);
  expect(summarize(peaks)).toMatchObject({ peak: null, ties: 0, coverage: '0/60分' });
  peaks[12] = 0;
  expect(summarize(peaks)).toMatchObject({ peak: 0, ties: 1, coverage: '1/60分' });
  expect(summarize(peaks.fill(0))).toMatchObject({ peak: 0, ties: 60, coverage: '60/60分' });
  expect(summarize([2, null, 1, 2]).ties).toBe(2);
});

it('集計単位をJSTの時刻境界に揃え、最大値・未計測・暫定フラグを正しく集計する', () => {
  const rows = [
    { unix: 60, count: 2, label: '01/01 09:01' },
    { unix: 120, count: null, label: '01/01 09:02' },
    { unix: 300, count: 5, label: '01/01 09:05' },
    { unix: 360, count: null, label: '01/01 09:06' },
    { unix: 600, count: null, label: '01/01 09:10' },
  ];
  const buckets = bucketAccessRows(rows, 5, 300);
  expect(buckets).toHaveLength(3);
  expect(buckets[0]).toMatchObject({ startUnix: 60, endUnix: 120, peak: 2, measured: 1, total: 2, hasCurrent: false, label: '01/01 09:01〜09:02' });
  expect(buckets[1]).toMatchObject({ startUnix: 300, endUnix: 360, peak: 5, measured: 1, total: 2, hasCurrent: true, label: '01/01 09:05〜09:06' });
  expect(buckets[2]).toMatchObject({ startUnix: 600, endUnix: 600, peak: null, measured: 0, total: 1, hasCurrent: false, label: '01/01 09:10' });
});

it('1日単位の集計は日本時間0時で区切る', () => {
  const dec31_2359 = jstInputToUnix('2026-12-31T23:59')!;
  const jan01_0000 = jstInputToUnix('2027-01-01T00:00')!;
  const rows = [
    { unix: dec31_2359, count: 3, label: '12/31 23:59' },
    { unix: jan01_0000, count: 7, label: '01/01 00:00' },
  ];
  const buckets = bucketAccessRows(rows, 1440);
  expect(buckets).toHaveLength(2);
  expect(buckets[0].peak).toBe(3);
  expect(buckets[1].peak).toBe(7);
});

it('JSTのdatetime-local変換が往復一致し、不正な日付はnullを返す', () => {
  const unix = jstInputToUnix('2026-12-31T10:30');
  expect(unix).not.toBeNull();
  expect(unixToJstInput(unix!)).toBe('2026-12-31T10:30');
  expect(jstInputToUnix('2026-02-30T10:00')).toBeNull();
  expect(jstInputToUnix('invalid')).toBeNull();
});

it('自動単位とグラフ間引きが範囲に応じて見やすい棒数になる', () => {
  expect(pickAutoBucketMinutes(60)).toBe(1);
  expect(pickAutoBucketMinutes(360)).toBe(5);
  expect(pickAutoBucketMinutes(1440)).toBe(15);
  expect(pickAutoBucketMinutes(4320)).toBe(60);
  expect(pickAutoBucketMinutes(MAX_HISTORY_MINUTES)).toBe(120);
  expect(pickChartBucketMinutes(1, MAX_HISTORY_MINUTES)).toBe(28);
  expect(pickChartBucketMinutes(15, 1440)).toBe(15);
  expect(formatUnitLabel(45)).toBe('45分');
  expect(formatUnitLabel(120)).toBe('2時間');
  expect(formatUnitLabel(1440)).toBe('1日');
});

it('7日未満の履歴しかない場合は案内文を出し、7日分揃っていれば出さない', () => {
  const stats = { start_unix: 86400, peaks: [0] };
  expect(historyNotice(stats)).toBe('01/02 09:00 より前のデータはありません。');
  expect(historyNotice({ ...stats, peaks: Array(MAX_HISTORY_MINUTES - 1).fill(0) })).not.toBeNull();
  expect(historyNotice({ ...stats, peaks: Array(MAX_HISTORY_MINUTES).fill(0) })).toBeNull();
});

it('過去の選択が失効して最新区間だけになったら、その後の更新も追従する', () => {
  const stats = { start_unix: 86400, peaks: [0] };
  const end = resolveAccessEnd(3600, stats.start_unix, stats.peaks.length, 60);
  expect(end).toBeNull();
  expect(accessWindow(stats, end, 60).map(row => row.count)).toEqual([0]);
  stats.peaks.push(3);
  expect(accessWindow(stats, end, 60).map(row => row.count)).toEqual([0, 3]);
});

it('選択の終了時刻が履歴の先頭に達したら、残っている最古の区間へ移る', () => {
  expect(resolveAccessEnd(3600, 3600, 121, 60)).toBe(7200);
  expect(resolveAccessEnd(7200, 3600, 121, 60)).toBe(7200);
  expect(resolveAccessEnd(null, 3600, 121, 60)).toBeNull();
});

it('縦軸の目盛りは0人と欠測だけでも1人以上の上限を返す', () => {
  expect(accessTicks([null, 2, 15])).toEqual([16, 12, 8, 4, 0]);
  expect(accessTicks([null])).toEqual([1, 0]);
  expect(accessTicks([0])).toEqual([1, 0]);
});

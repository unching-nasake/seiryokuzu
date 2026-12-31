import { h, render } from 'preact';
import { act } from 'preact/test-utils';
import { expect, it, vi } from 'vitest';
import { api } from '../../shared/api';
import { FakeDocument } from '../testFakeDom';
import {
  accessFormatters,
  accessTicks,
  accessWindow,
  AdminAccessTab,
  bucketAccessRows,
  formatBucketLabel,
  formatUnitLabel,
  historyNotice,
  jstInputToUnix,
  MAX_HISTORY_MINUTES,
  pickAutoBucketMinutes,
  pickChartBucketMinutes,
  resolveAccessEnd,
  summarize,
  TABLE_PAGE_SIZE,
  unixToJstInput,
} from './AdminAccessTab';

type FakeEl = FakeDocument['body'];

function findElements(root: FakeEl, tag: string): FakeEl[] {
  const result: FakeEl[] = [];
  const visit = (node: FakeEl) => {
    if (node.nodeType === 1 && node.tagName === tag.toUpperCase()) result.push(node);
    for (const child of node.childNodes) {
      if (child.nodeType === 1) visit(child as FakeEl);
    }
  };
  visit(root);
  return result;
}

function findButton(root: FakeEl, label: string) {
  return findElements(root, 'button').find(btn => btn.textContent.trim() === label);
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

it('停止中の未計測と接続0人を別々の分として保持する', () => {
  const rows = accessWindow({ start_unix: 60, peaks: [2, null, 0] }, null, 60);
  expect(rows.map(({ unix, count }) => [unix, count])).toEqual([[60, 2], [120, null], [180, 0]]);
});

it('指定した表示幅で最新と過去を重複なく分け、更新中も過去の終了時刻を維持する', () => {
  const stats = { start_unix: 0, peaks: Array.from({ length: 62 }, (_, i) => i) };
  const latest = accessWindow(stats, null, 60);
  expect(latest).toHaveLength(60);
  expect(latest[0]).toEqual({ unix: 120, count: 2 });
  stats.peaks.push(62);
  expect(accessWindow(stats, latest[0].unix, 60).map(row => row.count)).toEqual([0, 1]);
  expect(accessWindow(stats, null, 5).map(row => row.count)).toEqual([58, 59, 60, 61, 62]);
});

it('計測分だけで最大と同率件数を求め、全欠測と全0を区別する', () => {
  const peaks = Array(60).fill(null);
  expect(summarize(peaks)).toMatchObject({ peak: null, ties: 0, peakIndex: -1, coverage: '0/60分' });
  peaks[12] = 0;
  expect(summarize(peaks)).toMatchObject({ peak: 0, ties: 1, peakIndex: 12, coverage: '1/60分' });
  expect(summarize(peaks.fill(0))).toMatchObject({ peak: 0, ties: 60, peakIndex: 0, coverage: '60/60分' });
  expect(summarize([2, null, 1, 2]).ties).toBe(2);
});

it('集計単位をJSTの時刻境界に揃え、最大値・未計測・暫定フラグを正しく集計する', () => {
  const rows = [
    { unix: 60, count: 2 },
    { unix: 120, count: null },
    { unix: 300, count: 5 },
    { unix: 360, count: null },
    { unix: 600, count: null },
  ];
  const buckets = bucketAccessRows(rows, 5, 300);
  expect(buckets).toHaveLength(3);
  expect(buckets[0]).toMatchObject({ startUnix: 60, endUnix: 120, peak: 2, measured: 1, total: 2, hasCurrent: false });
  expect(formatBucketLabel(buckets[0])).toBe('01/01 09:01〜09:02');
  expect(buckets[1]).toMatchObject({ startUnix: 300, endUnix: 360, peak: 5, measured: 1, total: 2, hasCurrent: true });
  expect(formatBucketLabel(buckets[1])).toBe('01/01 09:05〜09:06');
  expect(buckets[2]).toMatchObject({ startUnix: 600, endUnix: 600, peak: null, measured: 0, total: 1, hasCurrent: false });
  expect(formatBucketLabel(buckets[2])).toBe('01/01 09:10');
});

it('1日単位の集計は日本時間0時で区切る', () => {
  const dec31_2359 = jstInputToUnix('2026-12-31T23:59')!;
  const jan01_0000 = jstInputToUnix('2027-01-01T00:00')!;
  const rows = [
    { unix: dec31_2359, count: 3 },
    { unix: jan01_0000, count: 7 },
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

it('7日間×1分表示でも閉じた表の行を作らず、整形と親再描画時の再集計を抑える', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  const clearAdminSession = vi.fn();
  const stats = {
    start_unix: jstInputToUnix('2026-12-24T00:00')!,
    peaks: Array.from({ length: MAX_HISTORY_MINUTES }, (_, i) => i % 17 === 0 ? null : i % 12),
  };
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {
    setInterval: vi.fn(() => 1),
    clearInterval: vi.fn(),
  });
  vi.spyOn(api, 'adminAccessStats').mockResolvedValue(stats);
  const formatSpy = vi.spyOn(accessFormatters, 'time');

  try {
    await act(async () => { render(h(AdminAccessTab, { clearAdminSession }), root); });
    await flush();

    formatSpy.mockClear();
    const sevenDaysBtn = findButton(doc.body, '7日間')!;
    const oneMinuteBtn = findButton(doc.body, '1分')!;
    await act(async () => {
      sevenDaysBtn.click();
      oneMinuteBtn.click();
    });

    // 7日×1分でも表は閉じているため <tr> は0行、10,080件分の整形は起きない。
    expect(findElements(doc.body, 'tr')).toHaveLength(0);
    expect(formatSpy.mock.calls.length).toBeLessThan(1000);

    // 親の無関係な再描画では再整形しない。
    const callsAfterSwitch = formatSpy.mock.calls.length;
    await act(async () => { render(h(AdminAccessTab, { clearAdminSession }), root); });
    expect(formatSpy.mock.calls.length).toBe(callsAfterSwitch);

    // 表を開くと最大 TABLE_PAGE_SIZE 行だけ描画する（ヘッダ行 + 本文行）。
    const details = findElements(doc.body, 'details')[0];
    (details as unknown as { open: boolean }).open = true;
    await act(async () => { details.dispatchToggle(); });
    const rowsPage0 = findElements(doc.body, 'tbody')[0];
    expect(rowsPage0.childNodes).toHaveLength(TABLE_PAGE_SIZE);

    // 次のページへ移動しても描画行数は増えず TABLE_PAGE_SIZE 以下に保たれる。
    const olderBtn = findButton(doc.body, `古い${TABLE_PAGE_SIZE}件 →`)!;
    await act(async () => { olderBtn.click(); });
    const rowsPage1 = findElements(doc.body, 'tbody')[0];
    expect(rowsPage1.childNodes).toHaveLength(TABLE_PAGE_SIZE);

    // 表を閉じると再び行は破棄される。
    (details as unknown as { open: boolean }).open = false;
    await act(async () => { details.dispatchToggle(); });
    expect(findElements(doc.body, 'tr')).toHaveLength(0);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('表示範囲や集計単位を変更しても全保持履歴の共通縦軸を維持する', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  const clearAdminSession = vi.fn();
  const peaks: (number | null)[] = Array(120).fill(null);
  peaks[10] = 40;
  peaks[110] = 4;
  const stats = {
    start_unix: jstInputToUnix('2026-12-31T00:00')!,
    peaks,
  };
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {
    setInterval: vi.fn(() => 1),
    clearInterval: vi.fn(),
  });
  vi.spyOn(api, 'adminAccessStats').mockResolvedValue(stats);

  try {
    await act(async () => { render(h(AdminAccessTab, { clearAdminSession }), root); });
    await flush();

    const getScaleLabels = () => {
      const scale = findElements(doc.body, 'div').find(el => el.className === 'access-scale')!;
      return findElements(scale, 'span').map(s => s.textContent.trim());
    };
    const getBarHeights = () => {
      const chart = findElements(doc.body, 'div').find(el => el.className.startsWith('access-chart'))!;
      return findElements(chart, 'span').map(s => (s.style as unknown as Record<string, string>).height);
    };

    // 初期表示（全120分を含む24時間）: 最大40人の共通尺度。
    expect(getScaleLabels()).toEqual(['40人', '30人', '20人', '10人', '0人']);
    expect(getBarHeights()).toEqual(['100%', '10%']);

    // 最新1時間（最大4人の区間のみ）に絞っても縦軸は40人基準のまま、棒の高さも10%。
    await act(async () => { findButton(doc.body, '1時間')!.click(); });
    expect(getScaleLabels()).toEqual(['40人', '30人', '20人', '10人', '0人']);
    expect(getBarHeights()).toEqual(['10%']);

    // 集計単位を変更しても縦軸は変化しない。
    await act(async () => { findButton(doc.body, '1時間')!.click(); });
    const unitButtons = findElements(doc.body, 'button').filter(b => b.textContent.trim() === '1時間');
    await act(async () => { unitButtons[1].click(); });
    expect(getScaleLabels()).toEqual(['40人', '30人', '20人', '10人', '0人']);
    expect(getBarHeights()).toEqual(['10%']);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('端数バケットのグラフ幅は欠測を含む所属分数に比例する（61分→1:60）', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  const clearAdminSession = vi.fn();
  const stats = {
    start_unix: jstInputToUnix('2026-12-31T00:59')!,
    peaks: Array.from({ length: 61 }, (_, i) => i === 0 ? 5 : (i === 30 ? 10 : null)),
  };
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {
    setInterval: vi.fn(() => 1),
    clearInterval: vi.fn(),
  });
  vi.spyOn(api, 'adminAccessStats').mockResolvedValue(stats);

  try {
    await act(async () => { render(h(AdminAccessTab, { clearAdminSession }), root); });
    await flush();

    // 集計単位を 1時間（60分）に切り替え。
    const unitButtons = findElements(doc.body, 'button').filter(b => b.textContent.trim() === '1時間');
    await act(async () => { unitButtons[1].click(); });

    const chart = findElements(doc.body, 'div').find(el => el.className.startsWith('access-chart'))!;
    const bars = chart.childNodes.filter(n => n.nodeType === 1) as FakeEl[];
    expect(bars).toHaveLength(2);
    expect((bars[0].style as unknown as Record<string, number>).flexGrow).toBe(1);
    expect((bars[1].style as unknown as Record<string, number>).flexGrow).toBe(60);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('125分履歴を60分幅で往復したとき端数ページの移動ボタンが実際の移動幅を示す', async () => {
  const doc = new FakeDocument();
  const root = doc.body as unknown as Element;
  const clearAdminSession = vi.fn();
  const start = jstInputToUnix('2026-12-31T00:00')!;
  const stats = {
    start_unix: start,
    peaks: Array.from({ length: 125 }, (_, i) => i),
  };
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', {
    setInterval: vi.fn(() => 1),
    clearInterval: vi.fn(),
  });
  vi.spyOn(api, 'adminAccessStats').mockResolvedValue(stats);

  try {
    await act(async () => { render(h(AdminAccessTab, { clearAdminSession }), root); });
    await flush();

    await act(async () => { findButton(doc.body, '1時間')!.click(); });

    const rangeText = () => findElements(doc.body, 'p').find(p => p.textContent.includes('〜'))!.textContent;
    const prevBtn = () => findElements(doc.body, 'button').find(b => b.textContent.includes('← 前の'))!;
    const nextBtn = () => findElements(doc.body, 'button').find(b => b.textContent.includes('次の') && b.textContent.includes('→'))!;

    // 最新60分 (01:05〜02:04)
    expect(rangeText()).toContain('12/31 01:05〜12/31 02:04');
    expect(prevBtn().textContent.trim()).toBe('← 前の1時間');
    expect(nextBtn().disabled).toBe(true);

    // 1つ前 (00:05〜01:04)
    await act(async () => { prevBtn().click(); });
    expect(rangeText()).toContain('12/31 00:05〜12/31 01:04');
    expect(prevBtn().textContent.trim()).toBe('← 前の5分');
    expect(nextBtn().textContent.trim()).toBe('次の1時間 →');

    // 最古の端数5分 (00:00〜00:04) でも「次の1時間 →」と正確に案内する
    await act(async () => { prevBtn().click(); });
    expect(rangeText()).toContain('12/31 00:00〜12/31 00:04');
    expect(prevBtn().disabled).toBe(true);
    expect(nextBtn().textContent.trim()).toBe('次の1時間 →');

    // 往復で重複・抜けなく最新へ戻る
    await act(async () => { nextBtn().click(); });
    expect(rangeText()).toContain('12/31 00:05〜12/31 01:04');
    await act(async () => { nextBtn().click(); });
    expect(rangeText()).toContain('12/31 01:05〜12/31 02:04');
    expect(nextBtn().disabled).toBe(true);
  } finally {
    act(() => render(null, root));
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

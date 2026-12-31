import { useEffect, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { clearIfUnauthorized } from './adminSession';

type Stats = Awaited<ReturnType<typeof api.adminAccessStats>>;

export interface AccessRow {
  unix: number;
  count: number | null;
  label: string;
}

export interface AccessBucket {
  startUnix: number;
  endUnix: number;
  peak: number | null;
  measured: number;
  total: number;
  hasCurrent: boolean;
  label: string;
}

export const MAX_HISTORY_MINUTES = 7 * 24 * 60;
export const DEFAULT_SPAN_MINUTES = 24 * 60;
export const MAX_CHART_BARS = 360;
const INITIAL_TABLE_ROWS = 200;
const JST_OFFSET_SECONDS = 9 * 60 * 60;

const AUTO_BUCKET_STEPS = [1, 2, 5, 10, 15, 30, 60, 120, 180, 360, 720, 1440];

const RANGE_PRESETS = [
  { label: '1時間', minutes: 60 },
  { label: '6時間', minutes: 6 * 60 },
  { label: '24時間', minutes: 24 * 60 },
  { label: '3日間', minutes: 3 * 24 * 60 },
  { label: '7日間', minutes: 7 * 24 * 60 },
] as const;

const UNIT_PRESETS: readonly { label: string; minutes: number | null }[] = [
  { label: '自動', minutes: null },
  { label: '1分', minutes: 1 },
  { label: '5分', minutes: 5 },
  { label: '15分', minutes: 15 },
  { label: '30分', minutes: 30 },
  { label: '1時間', minutes: 60 },
  { label: '6時間', minutes: 360 },
  { label: '1日', minutes: 1440 },
];

const formatCount = (count: number | null) => count === null ? '未計測' : `${count}人`;

const formatter = new Intl.DateTimeFormat('ja-JP', {
  timeZone: 'Asia/Tokyo', month: '2-digit', day: '2-digit',
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
});

const time = (unix: number) => formatter.format(unix * 1000);

const pad2 = (n: number) => String(n).padStart(2, '0');

export function clampSpanMinutes(minutes: number) {
  if (!Number.isFinite(minutes)) return DEFAULT_SPAN_MINUTES;
  return Math.min(MAX_HISTORY_MINUTES, Math.max(1, Math.round(minutes)));
}

export function clampBucketMinutes(minutes: number) {
  if (!Number.isFinite(minutes)) return 1;
  return Math.min(MAX_HISTORY_MINUTES, Math.max(1, Math.round(minutes)));
}

export function pickAutoBucketMinutes(spanMinutes: number) {
  const span = clampSpanMinutes(spanMinutes);
  return AUTO_BUCKET_STEPS.find(step => Math.ceil(span / step) <= 96) ?? 1440;
}

export function pickChartBucketMinutes(bucketMinutes: number, spanMinutes: number) {
  const base = clampBucketMinutes(bucketMinutes);
  const span = clampSpanMinutes(spanMinutes);
  if (Math.ceil(span / base) <= MAX_CHART_BARS) return base;
  const multiplier = Math.ceil(span / (base * MAX_CHART_BARS));
  return base * multiplier;
}

export function formatUnitLabel(minutes: number) {
  if (minutes % 1440 === 0) return `${minutes / 1440}日`;
  if (minutes % 60 === 0) return `${minutes / 60}時間`;
  return `${minutes}分`;
}

export function unixToJstInput(unix: number) {
  const d = new Date((unix + JST_OFFSET_SECONDS) * 1000);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}T${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())}`;
}

export function jstInputToUnix(value: string) {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(value.trim());
  if (!m) return null;
  const [, y, mo, d, h, mi] = m;
  const ms = Date.UTC(Number(y), Number(mo) - 1, Number(d), Number(h), Number(mi));
  if (!Number.isFinite(ms)) return null;
  const parsed = new Date(ms);
  if (
    parsed.getUTCFullYear() !== Number(y) ||
    parsed.getUTCMonth() !== Number(mo) - 1 ||
    parsed.getUTCDate() !== Number(d) ||
    parsed.getUTCHours() !== Number(h) ||
    parsed.getUTCMinutes() !== Number(mi)
  ) {
    return null;
  }
  return Math.floor(ms / 1000) - JST_OFFSET_SECONDS;
}

export function accessWindow(stats: Stats, endUnix: number | null, spanMinutes = DEFAULT_SPAN_MINUTES): AccessRow[] {
  const span = clampSpanMinutes(spanMinutes);
  const end = endUnix === null ? stats.peaks.length
    : Math.min(stats.peaks.length, Math.max(1, Math.round((endUnix - stats.start_unix) / 60)));
  const start = Math.max(0, end - span);
  return stats.peaks.slice(start, end).map((count, index) => {
    const unix = stats.start_unix + (start + index) * 60;
    return { unix, count, label: time(unix) };
  });
}

export function historyNotice(stats: Stats) {
  return stats.peaks.length < MAX_HISTORY_MINUTES
    ? `${time(stats.start_unix)} より前のデータはありません。`
    : null;
}

export function summarize(counts: Stats['peaks']) {
  const measured = counts.filter((n): n is number => n !== null);
  const peak = measured.length ? Math.max(...measured) : null;
  const ties = peak === null ? 0 : measured.filter(n => n === peak).length;
  return { peak, ties, measured: measured.length, total: counts.length, coverage: `${measured.length}/${counts.length}分` };
}

export function bucketAccessRows(rows: AccessRow[], bucketMinutes: number, currentUnix: number | null = null): AccessBucket[] {
  const size = clampBucketMinutes(bucketMinutes) * 60;
  const buckets: AccessBucket[] = [];
  let activeKey: number | null = null;
  let currentBucket: AccessBucket | null = null;

  for (const row of rows) {
    const key = Math.floor((row.unix + JST_OFFSET_SECONDS) / size) * size - JST_OFFSET_SECONDS;
    if (key !== activeKey || !currentBucket) {
      activeKey = key;
      currentBucket = {
        startUnix: row.unix,
        endUnix: row.unix,
        peak: row.count,
        measured: row.count === null ? 0 : 1,
        total: 1,
        hasCurrent: currentUnix !== null && row.unix === currentUnix,
        label: '',
      };
      buckets.push(currentBucket);
    } else {
      currentBucket.endUnix = row.unix;
      currentBucket.total += 1;
      if (row.count !== null) {
        currentBucket.measured += 1;
        currentBucket.peak = currentBucket.peak === null ? row.count : Math.max(currentBucket.peak, row.count);
      }
      if (currentUnix !== null && row.unix === currentUnix) {
        currentBucket.hasCurrent = true;
      }
    }
  }

  for (const bucket of buckets) {
    const startLabel = time(bucket.startUnix);
    if (bucket.startUnix === bucket.endUnix) {
      bucket.label = startLabel;
    } else {
      const endLabel = time(bucket.endUnix);
      bucket.label = startLabel.slice(0, 5) === endLabel.slice(0, 5)
        ? `${startLabel}〜${endLabel.slice(-5)}`
        : `${startLabel}〜${endLabel}`;
    }
  }
  return buckets;
}

export function resolveAccessEnd(end: number | null, start: number, lengthMinutes: number, spanMinutes: number) {
  if (end === null || end > start) return end;
  const span = clampSpanMinutes(spanMinutes);
  return lengthMinutes > span ? start + span * 60 : null;
}

export function accessTicks(peaks: (number | null)[]) {
  const max = Math.max(1, ...peaks.map(n => n ?? 0));
  const step = Math.ceil(max / 4);
  return Array.from({ length: Math.ceil(max / step) + 1 }, (_, i) => i * step).reverse();
}

const bucketTooltip = (b: AccessBucket) => {
  const provisional = b.hasCurrent && b.peak !== null ? '（暫定）' : '';
  if (b.total === 1) return `${b.label}　${formatCount(b.peak)}${provisional}`;
  const peakText = b.peak === null ? '未計測' : `最大${formatCount(b.peak)}${provisional}`;
  return `${b.label}　${peakText}　計測${b.measured}/${b.total}分`;
};

export function AdminAccessTab({ clearAdminSession }: { clearAdminSession: () => void }) {
  const [stats, setStats] = useState<(Stats & { fetched: string }) | null>(null);
  const [end, setEnd] = useState<number | null>(null);
  const [spanMinutes, setSpanMinutes] = useState<number>(DEFAULT_SPAN_MINUTES);
  const [bucketMode, setBucketMode] = useState<number | null>(null);
  const [unitInput, setUnitInput] = useState<string>('');
  const [showAllRows, setShowAllRows] = useState(false);
  const [expired, setExpired] = useState(false);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let closed = false;
    let loading = false;
    const refresh = async () => {
      if (document.hidden || loading) return;
      loading = true;
      try {
        const data = await api.adminAccessStats();
        if (!closed) {
          setStats({ ...data, fetched: new Date().toLocaleString('ja-JP', { timeZone: 'Asia/Tokyo' }) });
          setFailed(false);
        }
      } catch (err) {
        if (!closed && !clearIfUnauthorized(err, clearAdminSession)) setFailed(true);
      } finally {
        loading = false;
      }
    };
    void refresh();
    const timer = window.setInterval(refresh, 15_000);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      closed = true;
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [clearAdminSession]);

  const notice = stats && historyNotice(stats);
  const selected = stats ? resolveAccessEnd(end, stats.start_unix, stats.peaks.length, spanMinutes) : end;
  useEffect(() => {
    if (selected !== end) {
      setExpired(true);
      setEnd(selected);
    }
  }, [selected, end]);

  const rows = stats ? accessWindow(stats, selected, spanMinutes) : [];
  const first = rows[0];
  const last = rows.at(-1);
  const latestEnd = stats ? stats.start_unix + stats.peaks.length * 60 : 0;
  const current = stats ? latestEnd - 60 : 0;
  const actualSpanMinutes = rows.length || spanMinutes;
  const effectiveBucket = bucketMode === null
    ? pickAutoBucketMinutes(actualSpanMinutes)
    : clampBucketMinutes(bucketMode);
  const chartBucket = pickChartBucketMinutes(effectiveBucket, actualSpanMinutes);
  const buckets = bucketAccessRows(rows, effectiveBucket, current);
  const chartBuckets = chartBucket === effectiveBucket
    ? buckets
    : bucketAccessRows(rows, chartBucket, current);
  const { peak, ties, coverage } = summarize(rows.map(row => row.count));
  const peakRow = rows.find(row => row.count === peak);
  const ticks = accessTicks(chartBuckets.map(b => b.peak));

  const chooseEnd = (value: number | null) => {
    setExpired(false);
    setShowAllRows(false);
    setEnd(value);
  };

  const choosePresetRange = (minutes: number) => {
    setExpired(false);
    setShowAllRows(false);
    setSpanMinutes(clampSpanMinutes(minutes));
  };

  const chooseUnitPreset = (minutes: number | null) => {
    setShowAllRows(false);
    setBucketMode(minutes);
    setUnitInput(minutes === null ? '' : String(minutes));
  };

  const handleStartInput = (value: string) => {
    if (!stats || !last) return;
    const parsed = jstInputToUnix(value);
    if (parsed === null) return;
    const currentEnd = selected ?? latestEnd;
    const clampedStart = Math.max(stats.start_unix, Math.min(currentEnd - 60, parsed));
    const nextSpan = clampSpanMinutes(Math.round((currentEnd - clampedStart) / 60));
    setExpired(false);
    setShowAllRows(false);
    setSpanMinutes(nextSpan);
    if (selected === null) setEnd(currentEnd);
  };

  const handleEndInput = (value: string) => {
    if (!stats || !first) return;
    const parsed = jstInputToUnix(value);
    if (parsed === null) return;
    const endExclusive = Math.min(latestEnd, Math.max(stats.start_unix + 60, parsed + 60));
    setExpired(false);
    setShowAllRows(false);
    if (endExclusive > first.unix) {
      setSpanMinutes(clampSpanMinutes(Math.round((endExclusive - first.unix) / 60)));
    }
    setEnd(endExclusive >= latestEnd ? null : endExclusive);
  };

  const handleUnitInput = (value: string) => {
    setUnitInput(value);
    const trimmed = value.trim();
    if (!trimmed) {
      setBucketMode(null);
      return;
    }
    const n = Number(trimmed);
    if (Number.isFinite(n) && n >= 1) {
      setShowAllRows(false);
      setBucketMode(clampBucketMinutes(n));
    }
  };

  const handleUnitBlur = () => {
    if (bucketMode === null) {
      setUnitInput('');
    } else {
      setUnitInput(String(bucketMode));
    }
  };

  const reversedBuckets = buckets.slice().reverse();
  const visibleRows = showAllRows ? reversedBuckets : reversedBuckets.slice(0, INITIAL_TABLE_ROWS);
  const hiddenRowCount = reversedBuckets.length - visibleRows.length;
  const isDense = chartBuckets.length > 90;

  return (
    <section class="admin-card admin-access">
      <h2>アカウントの同時接続人数</h2>
      <p class="admin-sub">各分の最大人数（日本時間）。匿名接続を除き、複数タブも1人として集計します。</p>
      <p class="admin-sub">直近7日間を保存。斜線は未計測です。15秒ごとに更新し、最新の分を含む最大値は暫定です。</p>
      {failed && <p role="alert">{stats ? '更新に失敗しました。前回取得した値を表示しています。' : '統計を取得できませんでした。'}自動で再試行します。</p>}
      {!stats && !failed && <p>読み込み中…</p>}
      {stats && first && last && (
        <>
          <p class="admin-sub">最終取得：{stats.fetched} JST</p>
          {notice && <p class="admin-sub">{notice}</p>}
          {expired && <p role="status">表示期間が7日間の保持期限を過ぎたため、
            {selected === null ? '最新の追従に戻りました。' : '最古の閲覧可能区間に移動しました。'}</p>}

          <div class="access-controls">
            <div class="access-control-group">
              <span class="admin-sub">表示範囲</span>
              <div class="size-selector" role="group" aria-label="表示範囲プリセット">
                {RANGE_PRESETS.map(preset => (
                  <button
                    key={preset.minutes}
                    type="button"
                    class={`size-pill${spanMinutes === preset.minutes ? ' active' : ''}`}
                    onClick={() => choosePresetRange(preset.minutes)}
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
              <div class="access-range-inputs">
                <label>
                  開始
                  <input
                    type="datetime-local"
                    class="admin-tab"
                    min={unixToJstInput(stats.start_unix)}
                    max={unixToJstInput(last.unix)}
                    value={unixToJstInput(first.unix)}
                    onChange={e => handleStartInput(e.currentTarget.value)}
                  />
                </label>
                <span aria-hidden="true">〜</span>
                <label>
                  終了
                  <input
                    type="datetime-local"
                    class="admin-tab"
                    min={unixToJstInput(stats.start_unix)}
                    max={unixToJstInput(current)}
                    value={unixToJstInput(last.unix)}
                    onChange={e => handleEndInput(e.currentTarget.value)}
                  />
                </label>
              </div>
            </div>

            <div class="access-control-group">
              <span class="admin-sub">集計単位</span>
              <div class="size-selector" role="group" aria-label="集計単位プリセット">
                {UNIT_PRESETS.map(preset => {
                  const active = bucketMode === preset.minutes;
                  return (
                    <button
                      key={preset.label}
                      type="button"
                      class={`size-pill${active ? ' active' : ''}`}
                      onClick={() => chooseUnitPreset(preset.minutes)}
                    >
                      {preset.label}
                    </button>
                  );
                })}
                <label class="access-unit-label">
                  自由
                  <input
                    type="number"
                    min={1}
                    max={MAX_HISTORY_MINUTES}
                    step={1}
                    class="admin-tab access-unit-input"
                    placeholder={String(effectiveBucket)}
                    value={unitInput}
                    aria-label="集計単位（分）"
                    onInput={e => handleUnitInput(e.currentTarget.value)}
                    onBlur={handleUnitBlur}
                  />
                  分
                </label>
              </div>
            </div>
          </div>

          <div class="size-selector">
            <button type="button" class="admin-tab" disabled={first.unix <= stats.start_unix}
              onClick={() => chooseEnd(first.unix)}>← 前の{formatUnitLabel(actualSpanMinutes)}</button>
            <button type="button" class="admin-tab" disabled={selected === null} onClick={() => {
              const next = last.unix + (spanMinutes + 1) * 60;
              chooseEnd(next >= latestEnd ? null : next);
            }}>次の{formatUnitLabel(actualSpanMinutes)} →</button>
            <button type="button" class="admin-tab" disabled={selected === null} onClick={() => chooseEnd(null)}>最新</button>
          </div>

          <div aria-live="polite">
            <p>
              {selected === null ? '最新を追従' : '過去を閲覧中'}　{first.label}〜{last.label}
              　（{formatUnitLabel(actualSpanMinutes)}・単位：{bucketMode === null ? `自動 ${formatUnitLabel(effectiveBucket)}` : formatUnitLabel(effectiveBucket)}）
            </p>
            <strong>{peak === null ? `全分未計測（計測${coverage}）` :
              `計測した${coverage}の最大：${formatCount(peak)}（${peakRow?.label}${ties > 1 ? ' ほか' + (ties - 1) + '件' : ''}）`}
              {last.unix === current && peak !== null && ' 暫定'}
            </strong>
          </div>

          {chartBucket !== effectiveBucket && (
            <p class="admin-sub">棒数が多いため、グラフは {formatUnitLabel(chartBucket)} 単位で表示しています（表は {formatUnitLabel(effectiveBucket)} 単位）。</p>
          )}

          <div class="access-plot" aria-hidden="true">
            <div class="access-scale">{ticks.map(n => <span key={n}>{n}人</span>)}</div>
            <div class={`access-chart${isDense ? ' is-dense' : ''}`} style={{ backgroundSize: `100% ${100 / (ticks.length - 1)}%` }}>
              {chartBuckets.map(bucket => (
                <div
                  key={bucket.startUnix}
                  title={bucketTooltip(bucket)}
                  class={bucket.peak === null ? 'access-gap' : bucket.measured < bucket.total ? 'access-partial' : ''}
                >
                  {bucket.peak !== null && <span style={{ height: `${100 * bucket.peak / ticks[0]}%` }} />}
                </div>
              ))}
            </div>
            <div class="admin-sub access-axis"><span>{first.label}</span><span>{last.label}</span></div>
          </div>

          <details>
            <summary>
              {effectiveBucket === 1 ? `分ごとの人数（${buckets.length}分）` : `${formatUnitLabel(effectiveBucket)}ごとの最大人数（${buckets.length}区間）`}
            </summary>
            <table>
              <thead>
                <tr>
                  <th>期間（日本時間）</th>
                  <th>最大同時接続人数</th>
                  {effectiveBucket > 1 && <th>計測</th>}
                </tr>
              </thead>
              <tbody>{visibleRows.map(bucket => (
                <tr key={bucket.startUnix}>
                  <td>{bucket.label}</td>
                  <td>{formatCount(bucket.peak)}{bucket.hasCurrent && bucket.peak !== null && '（暫定）'}</td>
                  {effectiveBucket > 1 && <td>{bucket.measured}/{bucket.total}分</td>}
                </tr>
              ))}</tbody>
            </table>
            {hiddenRowCount > 0 && (
              <button type="button" class="admin-tab" onClick={() => setShowAllRows(true)}>
                残り {hiddenRowCount} 件もすべて表示
              </button>
            )}
          </details>
        </>
      )}
    </section>
  );
}

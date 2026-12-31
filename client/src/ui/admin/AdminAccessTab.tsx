import { useEffect, useMemo, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { clearIfUnauthorized } from './adminSession';

type Stats = Awaited<ReturnType<typeof api.adminAccessStats>>;

export interface AccessRow {
  unix: number;
  count: number | null;
}

export interface AccessBucket {
  startUnix: number;
  endUnix: number;
  peak: number | null;
  measured: number;
  total: number;
  hasCurrent: boolean;
}

export const MAX_HISTORY_MINUTES = 7 * 24 * 60;
export const DEFAULT_SPAN_MINUTES = 24 * 60;
export const MAX_CHART_BARS = 360;
export const TABLE_PAGE_SIZE = 200;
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

export const accessFormatters = {
  time: (unix: number) => formatter.format(unix * 1000),
};

export const formatAccessTime = (unix: number) => accessFormatters.time(unix);

export function formatBucketLabel(bucket: AccessBucket) {
  const startLabel = formatAccessTime(bucket.startUnix);
  if (bucket.startUnix === bucket.endUnix) return startLabel;
  const endLabel = formatAccessTime(bucket.endUnix);
  return startLabel.slice(0, 5) === endLabel.slice(0, 5)
    ? `${startLabel}〜${endLabel.slice(-5)}`
    : `${startLabel}〜${endLabel}`;
}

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

export function accessWindowBounds(stats: Stats, endUnix: number | null, spanMinutes = DEFAULT_SPAN_MINUTES) {
  const span = clampSpanMinutes(spanMinutes);
  const endIndex = endUnix === null ? stats.peaks.length
    : Math.min(stats.peaks.length, Math.max(1, Math.round((endUnix - stats.start_unix) / 60)));
  const startIndex = Math.max(0, endIndex - span);
  return { startIndex, endIndex };
}

export function accessWindow(stats: Stats, endUnix: number | null, spanMinutes = DEFAULT_SPAN_MINUTES): AccessRow[] {
  const { startIndex, endIndex } = accessWindowBounds(stats, endUnix, spanMinutes);
  const rows: AccessRow[] = new Array(endIndex - startIndex);
  for (let i = startIndex; i < endIndex; i++) {
    rows[i - startIndex] = { unix: stats.start_unix + i * 60, count: stats.peaks[i] };
  }
  return rows;
}

export function historyNotice(stats: Stats) {
  return stats.peaks.length < MAX_HISTORY_MINUTES
    ? `${formatAccessTime(stats.start_unix)} より前のデータはありません。`
    : null;
}

export function summarize(counts: Stats['peaks']) {
  let peak: number | null = null;
  let ties = 0;
  let measured = 0;
  let peakIndex = -1;
  for (let i = 0; i < counts.length; i++) {
    const n = counts[i];
    if (n === null) continue;
    measured += 1;
    if (peak === null || n > peak) {
      peak = n;
      ties = 1;
      peakIndex = i;
    } else if (n === peak) {
      ties += 1;
    }
  }
  return { peak, ties, measured, total: counts.length, peakIndex, coverage: `${measured}/${counts.length}分` };
}

export function bucketAccessRows(rows: AccessRow[], bucketMinutes: number, currentUnix: number | null = null): AccessBucket[] {
  const size = clampBucketMinutes(bucketMinutes) * 60;
  const buckets: AccessBucket[] = [];
  let activeKey: number | null = null;
  let currentBucket: AccessBucket | null = null;

  for (let i = 0; i < rows.length; i++) {
    const row = rows[i];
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
  return buckets;
}

export function resolveAccessEnd(end: number | null, start: number, lengthMinutes: number, spanMinutes: number) {
  if (end === null || end > start) return end;
  const span = clampSpanMinutes(spanMinutes);
  return lengthMinutes > span ? start + span * 60 : null;
}

export function accessTicks(peaks: (number | null)[]) {
  let max = 1;
  for (let i = 0; i < peaks.length; i++) {
    const n = peaks[i];
    if (n !== null && n > max) max = n;
  }
  const step = Math.ceil(max / 4);
  return Array.from({ length: Math.ceil(max / step) + 1 }, (_, i) => i * step).reverse();
}

const bucketTooltip = (b: AccessBucket, label: string) => {
  const provisional = b.hasCurrent && b.peak !== null ? '（暫定）' : '';
  if (b.total === 1) return `${label}　${formatCount(b.peak)}${provisional}`;
  const peakText = b.peak === null ? '未計測' : `最大${formatCount(b.peak)}${provisional}`;
  return `${label}　${peakText}　計測${b.measured}/${b.total}分`;
};

export function AdminAccessTab({ clearAdminSession }: { clearAdminSession: () => void }) {
  const [stats, setStats] = useState<(Stats & { fetched: string }) | null>(null);
  const [end, setEnd] = useState<number | null>(null);
  const [spanMinutes, setSpanMinutes] = useState<number>(DEFAULT_SPAN_MINUTES);
  const [bucketMode, setBucketMode] = useState<number | null>(null);
  const [unitInput, setUnitInput] = useState<string>('');
  const [tableOpen, setTableOpen] = useState(false);
  const [tablePage, setTablePage] = useState(0);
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

  const notice = useMemo(() => (stats ? historyNotice(stats) : null), [stats]);
  const selected = stats ? resolveAccessEnd(end, stats.start_unix, stats.peaks.length, spanMinutes) : end;
  useEffect(() => {
    if (selected !== end) {
      setExpired(true);
      setEnd(selected);
    }
  }, [selected, end]);

  const ticks = useMemo(() => (stats ? accessTicks(stats.peaks) : []), [stats]);

  const derived = useMemo(() => {
    if (!stats) return null;
    const rows = accessWindow(stats, selected, spanMinutes);
    const first = rows[0];
    const last = rows.at(-1);
    if (!first || !last) return null;
    const latestEnd = stats.start_unix + stats.peaks.length * 60;
    const current = latestEnd - 60;
    const actualSpanMinutes = rows.length || spanMinutes;
    const effectiveBucket = bucketMode === null
      ? pickAutoBucketMinutes(actualSpanMinutes)
      : clampBucketMinutes(bucketMode);
    const chartBucket = pickChartBucketMinutes(effectiveBucket, actualSpanMinutes);
    const buckets = bucketAccessRows(rows, effectiveBucket, current);
    const chartBuckets = chartBucket === effectiveBucket
      ? buckets
      : bucketAccessRows(rows, chartBucket, current);
    const summary = summarize(rows.map(row => row.count));
    const peakUnix = summary.peakIndex >= 0 ? rows[summary.peakIndex].unix : null;
    return {
      first,
      last,
      latestEnd,
      current,
      actualSpanMinutes,
      effectiveBucket,
      chartBucket,
      buckets,
      chartBuckets,
      summary,
      peakUnix,
      firstLabel: formatAccessTime(first.unix),
      lastLabel: formatAccessTime(last.unix),
      peakLabel: peakUnix === null ? null : formatAccessTime(peakUnix),
    };
  }, [stats, selected, spanMinutes, bucketMode]);

  const totalPages = derived ? Math.max(1, Math.ceil(derived.buckets.length / TABLE_PAGE_SIZE)) : 1;
  const safePage = Math.min(tablePage, totalPages - 1);

  const visibleTableRows = useMemo(() => {
    if (!tableOpen || !derived) return [];
    const total = derived.buckets.length;
    const endIdx = total - safePage * TABLE_PAGE_SIZE;
    const startIdx = Math.max(0, endIdx - TABLE_PAGE_SIZE);
    const result: { bucket: AccessBucket; label: string }[] = [];
    for (let i = endIdx - 1; i >= startIdx; i--) {
      const bucket = derived.buckets[i];
      result.push({ bucket, label: formatBucketLabel(bucket) });
    }
    return result;
  }, [tableOpen, derived, safePage]);

  const chartItems = useMemo(() => {
    if (!derived) return [];
    return derived.chartBuckets.map(bucket => ({
      bucket,
      tooltip: bucketTooltip(bucket, formatBucketLabel(bucket)),
    }));
  }, [derived]);

  const chooseEnd = (value: number | null) => {
    setExpired(false);
    setTablePage(0);
    setEnd(value);
  };

  const choosePresetRange = (minutes: number) => {
    setExpired(false);
    setTablePage(0);
    setSpanMinutes(clampSpanMinutes(minutes));
  };

  const chooseUnitPreset = (minutes: number | null) => {
    setTablePage(0);
    setBucketMode(minutes);
    setUnitInput(minutes === null ? '' : String(minutes));
  };

  const handleStartInput = (value: string) => {
    if (!stats || !derived) return;
    const parsed = jstInputToUnix(value);
    if (parsed === null) return;
    const currentEnd = selected ?? derived.latestEnd;
    const clampedStart = Math.max(stats.start_unix, Math.min(currentEnd - 60, parsed));
    const nextSpan = clampSpanMinutes(Math.round((currentEnd - clampedStart) / 60));
    setExpired(false);
    setTablePage(0);
    setSpanMinutes(nextSpan);
    if (selected === null) setEnd(currentEnd);
  };

  const handleEndInput = (value: string) => {
    if (!stats || !derived) return;
    const parsed = jstInputToUnix(value);
    if (parsed === null) return;
    const endExclusive = Math.min(derived.latestEnd, Math.max(stats.start_unix + 60, parsed + 60));
    setExpired(false);
    setTablePage(0);
    if (endExclusive > derived.first.unix) {
      setSpanMinutes(clampSpanMinutes(Math.round((endExclusive - derived.first.unix) / 60)));
    }
    setEnd(endExclusive >= derived.latestEnd ? null : endExclusive);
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
      setTablePage(0);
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

  const prevSpanMinutes = stats && derived
    ? Math.min(spanMinutes, Math.max(0, Math.round((derived.first.unix - stats.start_unix) / 60)))
    : 0;
  const nextSpanMinutes = derived
    ? Math.min(spanMinutes, Math.max(0, Math.round((derived.latestEnd - (derived.last.unix + 60)) / 60)))
    : 0;
  const isDense = chartItems.length > 90;
  const pageStartNumber = safePage * TABLE_PAGE_SIZE + 1;
  const pageEndNumber = derived ? Math.min(derived.buckets.length, (safePage + 1) * TABLE_PAGE_SIZE) : 0;

  return (
    <section class="admin-card admin-access">
      <h2>アカウントの同時接続人数</h2>
      <p class="admin-sub">各分の最大人数（日本時間）。匿名接続を除き、複数タブも1人として集計します。</p>
      <p class="admin-sub">直近7日間を保存。斜線は未計測です。15秒ごとに更新し、最新の分を含む最大値は暫定です。</p>
      {failed && <p role="alert">{stats ? '更新に失敗しました。前回取得した値を表示しています。' : '統計を取得できませんでした。'}自動で再試行します。</p>}
      {!stats && !failed && <p>読み込み中…</p>}
      {stats && derived && (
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
                    max={unixToJstInput(derived.last.unix)}
                    value={unixToJstInput(derived.first.unix)}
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
                    max={unixToJstInput(derived.current)}
                    value={unixToJstInput(derived.last.unix)}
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
                    placeholder={String(derived.effectiveBucket)}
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
            <button type="button" class="admin-tab" disabled={derived.first.unix <= stats.start_unix}
              onClick={() => chooseEnd(derived.first.unix)}>
              {prevSpanMinutes > 0 ? `← 前の${formatUnitLabel(prevSpanMinutes)}` : '← 前の区間'}
            </button>
            <button type="button" class="admin-tab" disabled={selected === null} onClick={() => {
              const next = derived.last.unix + (spanMinutes + 1) * 60;
              chooseEnd(next >= derived.latestEnd ? null : next);
            }}>
              {nextSpanMinutes > 0 ? `次の${formatUnitLabel(nextSpanMinutes)} →` : '次の区間 →'}
            </button>
            <button type="button" class="admin-tab" disabled={selected === null} onClick={() => chooseEnd(null)}>最新</button>
          </div>

          <div aria-live="polite">
            <p>
              {selected === null ? '最新を追従' : '過去を閲覧中'}　{derived.firstLabel}〜{derived.lastLabel}
              　（{formatUnitLabel(derived.actualSpanMinutes)}・単位：{bucketMode === null ? `自動 ${formatUnitLabel(derived.effectiveBucket)}` : formatUnitLabel(derived.effectiveBucket)}）
            </p>
            <strong>{derived.summary.peak === null ? `全分未計測（計測${derived.summary.coverage}）` :
              `計測した${derived.summary.coverage}の最大：${formatCount(derived.summary.peak)}（${derived.peakLabel}${derived.summary.ties > 1 ? ' ほか' + (derived.summary.ties - 1) + '件' : ''}）`}
              {derived.last.unix === derived.current && derived.summary.peak !== null && ' 暫定'}
            </strong>
          </div>

          {derived.chartBucket !== derived.effectiveBucket && (
            <p class="admin-sub">棒数が多いため、グラフは {formatUnitLabel(derived.chartBucket)} 単位で表示しています（表は {formatUnitLabel(derived.effectiveBucket)} 単位）。</p>
          )}

          <div class="access-plot" aria-hidden="true">
            <div class="access-scale">{ticks.map(n => <span key={n}>{n}人</span>)}</div>
            <div class={`access-chart${isDense ? ' is-dense' : ''}`} style={{ backgroundSize: `100% ${100 / (ticks.length - 1)}%` }}>
              {chartItems.map(({ bucket, tooltip }) => (
                <div
                  key={bucket.startUnix}
                  title={tooltip}
                  style={{ flexGrow: bucket.total }}
                  class={bucket.peak === null ? 'access-gap' : bucket.measured < bucket.total ? 'access-partial' : ''}
                >
                  {bucket.peak !== null && <span style={{ height: `${100 * bucket.peak / ticks[0]}%` }} />}
                </div>
              ))}
            </div>
            <div class="admin-sub access-axis"><span>{derived.firstLabel}</span><span>{derived.lastLabel}</span></div>
          </div>

          <details open={tableOpen} onToggle={e => setTableOpen(e.currentTarget.open)}>
            <summary>
              {derived.effectiveBucket === 1 ? `分ごとの人数（${derived.buckets.length}分）` : `${formatUnitLabel(derived.effectiveBucket)}ごとの最大人数（${derived.buckets.length}区間）`}
            </summary>
            {tableOpen && (
              <>
                {totalPages > 1 && (
                  <div class="size-selector">
                    <span class="admin-sub">{pageStartNumber}〜{pageEndNumber}件 / 全{derived.buckets.length}件</span>
                    <button type="button" class="admin-tab" disabled={safePage <= 0}
                      onClick={() => setTablePage(p => Math.max(0, p - 1))}>← 新しい{TABLE_PAGE_SIZE}件</button>
                    <button type="button" class="admin-tab" disabled={safePage >= totalPages - 1}
                      onClick={() => setTablePage(p => Math.min(totalPages - 1, p + 1))}>古い{TABLE_PAGE_SIZE}件 →</button>
                  </div>
                )}
                <table>
                  <thead>
                    <tr>
                      <th>期間（日本時間）</th>
                      <th>最大同時接続人数</th>
                      {derived.effectiveBucket > 1 && <th>計測</th>}
                    </tr>
                  </thead>
                  <tbody>{visibleTableRows.map(({ bucket, label }) => (
                    <tr key={bucket.startUnix}>
                      <td>{label}</td>
                      <td>{formatCount(bucket.peak)}{bucket.hasCurrent && bucket.peak !== null && '（暫定）'}</td>
                      {derived.effectiveBucket > 1 && <td>{bucket.measured}/{bucket.total}分</td>}
                    </tr>
                  ))}</tbody>
                </table>
              </>
            )}
          </details>
        </>
      )}
    </section>
  );
}

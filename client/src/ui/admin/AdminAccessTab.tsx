import { useEffect, useState } from 'preact/hooks';
import { api } from '../../shared/api';
import { clearIfUnauthorized } from './adminSession';

type Stats = Awaited<ReturnType<typeof api.adminAccessStats>>;

const formatCount = (count: number | null) => count === null ? '未計測' : `${count}人`;

const formatter = new Intl.DateTimeFormat('ja-JP', {
  timeZone: 'Asia/Tokyo', month: '2-digit', day: '2-digit',
  hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
});

export function accessWindow(stats: Stats, endUnix: number | null) {
  const end = endUnix === null ? stats.peaks.length
    : Math.min(stats.peaks.length, Math.max(1, (endUnix - stats.start_unix) / 60));
  const start = Math.max(0, end - 60);
  return stats.peaks.slice(start, end).map((count, index) => {
    const unix = stats.start_unix + (start + index) * 60;
    return { unix, count, label: formatter.format(unix * 1000) };
  });
}

const time = (unix: number) => formatter.format(unix * 1000);

export function historyNotice(stats: Stats) {
  return stats.peaks.length < 1440 ? `${time(stats.start_unix)} より前のデータはありません。` : null;
}

export function summarize(counts: Stats['peaks']) {
  const measured = counts.filter((n): n is number => n !== null);
  const peak = measured.length ? Math.max(...measured) : null;
  const ties = peak === null ? 0 : measured.filter(n => n === peak).length;
  return { peak, ties, coverage: `${measured.length}/${counts.length}分` };
}

export function accessPeriods(stats: Stats) {
  const periods = [];
  for (let i = stats.peaks.length; i > 0; i -= 60) {
    const start = Math.max(0, i - 60);
    const end = stats.start_unix + i * 60;
    const { peak, coverage } = summarize(stats.peaks.slice(start, i));
    const range = `${time(stats.start_unix + start * 60)}〜${time(end - 60).slice(-5)}`;
    periods.push({ end, label: `${range}　${peak === null ? '未計測' : '最大' + formatCount(peak)}　計測${coverage}` });
  }
  return periods;
}

export function resolveAccessEnd(end: number | null, start: number, periods: ReturnType<typeof accessPeriods>) {
  if (end === null || end > start) return end;
  return periods.length > 1 ? periods[periods.length - 1].end : null;
}

export function accessTicks(peaks: Stats['peaks']) {
  const max = Math.max(1, ...peaks.map(n => n ?? 0));
  const step = Math.ceil(max / 4);
  return Array.from({ length: Math.ceil(max / step) + 1 }, (_, i) => i * step).reverse();
}

export function AdminAccessTab({ clearAdminSession }: { clearAdminSession: () => void }) {
  const [stats, setStats] = useState<(Stats & { fetched: string }) | null>(null);
  const [end, setEnd] = useState<number | null>(null);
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
  const periods = stats ? accessPeriods(stats) : [];
  const selected = stats ? resolveAccessEnd(end, stats.start_unix, periods) : end;
  useEffect(() => {
    if (selected !== end) {
      setExpired(true);
      setEnd(selected);
    }
  }, [selected, end]);
  const rows = stats ? accessWindow(stats, selected) : [];
  const first = rows[0];
  const last = rows.at(-1);
  const { peak, ties, coverage } = summarize(rows.map(row => row.count));
  const peakRow = rows.find(row => row.count === peak);
  const ticks = accessTicks(stats?.peaks ?? []);
  const current = periods[0]?.end - 60;
  const choose = (value: number | null) => {
    setExpired(false);
    setEnd(value);
  };
  return (
    <section class="admin-card admin-access">
      <h2>アカウントの同時接続人数</h2>
      <p class="admin-sub">各分の最大人数（日本時間）。匿名接続を除き、複数タブも1人として集計します。</p>
      <p class="admin-sub">直近24時間を保存。斜線は未計測です。15秒ごとに更新し、最新の分を含む最大値は暫定です。</p>
      {failed && <p role="alert">{stats ? '更新に失敗しました。前回取得した値を表示しています。' : '統計を取得できませんでした。'}自動で再試行します。</p>}
      {!stats && !failed && <p>読み込み中…</p>}
      {stats && first && last && (
        <>
          <p class="admin-sub">最終取得：{stats.fetched} JST</p>
          {notice && <p class="admin-sub">{notice}</p>}
          {expired && <p role="status">表示期間が24時間の保持期限を過ぎたため、
            {selected === null ? '最新の追従に戻りました。' : '最古の閲覧可能区間に移動しました。'}</p>}
          <label>直近24時間の概要（新しい順）
            <select class="admin-tab" value={selected ?? ''} onChange={e => choose(Number(e.currentTarget.value) || null)}>
              {selected !== null && !periods.some(p => p.end === selected) &&
                <option value={selected}>{first.label}〜{last.label.slice(-5)}（固定）</option>}
              {periods.map((p, i) => <option key={p.end} value={i ? p.end : ''}>{p.label}{i === 0 ? '（暫定）' : ''}</option>)}
            </select>
          </label>
          <div class="size-selector">
            <button class="admin-tab" disabled={first.unix <= stats.start_unix}
              onClick={() => choose(first.unix)}>← 前の60分</button>
            <button class="admin-tab" disabled={selected === null} onClick={() => {
              const next = last.unix + 61 * 60;
              choose(next >= periods[0].end ? null : next);
            }}>次の60分 →</button>
            <button class="admin-tab" disabled={selected === null} onClick={() => choose(null)}>最新</button>
          </div>
          <div aria-live="polite">
            <p>{selected === null ? '最新を追従' : '過去を閲覧中'}　{first.label}〜{last.label}</p>
            <strong>{peak === null ? `全分未計測（計測${coverage}）` :
              `計測した${coverage}の最大：${formatCount(peak)}（${peakRow?.label}${ties > 1 ? ' ほか' + (ties - 1) + '件' : ''}）`}
              {last.unix === current && peak !== null && ' 暫定'}
            </strong>
          </div>
          <div class="access-plot" aria-hidden="true">
            <div class="access-scale">{ticks.map(n => <span>{n}人</span>)}</div>
            <div class="access-chart" style={{ backgroundSize: `100% ${100 / (ticks.length - 1)}%` }}>
              {rows.map(row => (
                <div key={row.unix} title={`${row.label}　${formatCount(row.count)}`}
                  class={row.count === null ? 'access-gap' : ''}>
                  {row.count !== null && <span style={{ height: `${100 * row.count / ticks[0]}%` }} />}
                </div>
              ))}
            </div>
            <div class="admin-sub access-axis"><span>{first.label}</span><span>{last.label}</span></div>
          </div>
          <details>
            <summary>分ごとの人数（{rows.length}分）</summary>
            <table>
              <thead><tr><th>日時（日本時間）</th><th>最大同時接続人数</th></tr></thead>
              <tbody>{rows.slice().reverse().map(row => (
                <tr key={row.unix}><td>{row.label}</td><td>{formatCount(row.count)}{row.unix === current && row.count !== null && '（暫定）'}</td></tr>
              ))}</tbody>
            </table>
          </details>
        </>
      )}
    </section>
  );
}

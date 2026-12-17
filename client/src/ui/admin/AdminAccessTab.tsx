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

export function AdminAccessTab({ clearAdminSession }: { clearAdminSession: () => void }) {
  const [stats, setStats] = useState<Stats | null>(null);
  const [end, setEnd] = useState<number | null>(null);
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
          setStats(data);
          setEnd(prev => prev !== null && prev <= data.start_unix ? null : prev);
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

  const rows = stats ? accessWindow(stats, end) : [];
  const first = rows[0];
  const last = rows[rows.length - 1];
  const measured = rows.map(row => row.count).filter((n): n is number => n !== null);
  const peak = measured.length ? Math.max(...measured) : null;
  return (
    <section class="admin-card admin-access">
      <h2>アカウントの同時接続人数</h2>
      <p class="admin-sub">各分の最大人数（日本時間）。匿名接続を除き、複数タブも1人として集計します。</p>
      <p class="admin-sub">直近24時間を保存。斜線はサーバー停止などによる未計測の時間です。15秒ごとに更新し、進行中の分は暫定値です。</p>
      {failed && <p role="alert">統計を更新できませんでした。自動で再試行します。</p>}
      {!stats && !failed && <p>読み込み中…</p>}
      {stats && first && last && (
        <>
          <div class="size-selector">
            <button class="admin-tab" disabled={first.unix <= stats.start_unix}
              onClick={() => setEnd(first.unix)}>← 前の60分</button>
            <button class="admin-tab" disabled={end === null} onClick={() => {
              const next = last.unix + 61 * 60;
              setEnd(next >= stats.start_unix + stats.peaks.length * 60 ? null : next);
            }}>次の60分 →</button>
            <button class="admin-tab" disabled={end === null} onClick={() => setEnd(null)}>最新</button>
          </div>
          <strong>表示期間の最大　{formatCount(peak)}</strong>
          <div class="access-chart" aria-hidden="true">
            {rows.map(row => (
              <div key={row.unix} title={`${row.label}　${formatCount(row.count)}`}
                class={row.count === null ? 'access-gap' : ''}>
                {row.count !== null && <span style={{ height: `${100 * row.count / (peak || 1)}%` }} />}
              </div>
            ))}
          </div>
          <div class="admin-sub access-axis"><span>{first.label}</span><span>{last.label}</span></div>
          <details>
            <summary>分ごとの人数（{rows.length}分）</summary>
            <table>
              <thead><tr><th>日時（日本時間）</th><th>最大同時接続人数</th></tr></thead>
              <tbody>{rows.slice().reverse().map(row => (
                <tr key={row.unix}><td>{row.label}</td><td>{formatCount(row.count)}</td></tr>
              ))}</tbody>
            </table>
          </details>
        </>
      )}
    </section>
  );
}
